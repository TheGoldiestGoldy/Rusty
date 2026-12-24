// SPDX-License-Identifier: GPL-3.0-or-later
//! Native duplex filter and bounded planar processing.

#[path = "driver_pipewire_app.rs"]
mod app;
pub(crate) use app::PipeWireStream;
pub use app::{PipeWireCapture, PipeWireConfig, PipeWireTakeReader, PipeWireTakeSample};

use std::sync::Arc;

use crate::{
    AudioGraph, Controller, RenderEngine, StereoFrame, create_engine, driver::StartupTiming,
    monitor::RecordingMonitor,
};

/// Maximum quantum accepted by the provisional duplex adapter.
pub const MAX_DUPLEX_FRAMES: usize = 2048;

/// Owns the preallocated adaptation buffer and the render state on the audio thread.
pub struct DuplexProcessor {
    render: RenderEngine,
    interleaved: Box<[f32; MAX_DUPLEX_FRAMES * 2]>,
    capture: Arc<RecordingMonitor>,
    timing: Arc<StartupTiming>,
    first_callback: bool,
    app_capture: Option<Arc<PipeWireCapture>>,
    telemetry: Arc<crate::engine::EngineTelemetry>,
}

impl DuplexProcessor {
    /// Construction and allocation belong on the control thread.
    pub fn new(
        graph: AudioGraph,
        opened_ns: u64,
    ) -> (Self, Controller, Arc<RecordingMonitor>, Arc<StartupTiming>) {
        let (controller, render) = create_engine(graph);
        let telemetry = Arc::clone(controller.telemetry());
        let capture = Arc::new(RecordingMonitor::new());
        let timing = Arc::new(StartupTiming::new(opened_ns));
        (
            Self {
                render,
                interleaved: Box::new([0.0; MAX_DUPLEX_FRAMES * 2]),
                capture: Arc::clone(&capture),
                timing: Arc::clone(&timing),
                first_callback: true,
                app_capture: None,
                telemetry,
            },
            controller,
            capture,
            timing,
        )
    }

    /// Process one synchronized quantum. App playback can run without capture.
    /// The caller is responsible for validating the negotiated sample rate.
    pub fn process(
        &mut self,
        frames: usize,
        input: [Option<&[f32]>; 2],
        output: [Option<&mut [f32]>; 2],
        now_ns: u64,
    ) -> bool {
        self.timing.on_callback(&mut self.first_callback, now_ns);
        let [mut left_out, mut right_out] = output;
        if let Some(out) = left_out.as_deref_mut() {
            out.fill(0.0);
        }
        if let Some(out) = right_out.as_deref_mut() {
            out.fill(0.0);
        }
        let (Some(left_out), Some(right_out)) = (left_out, right_out) else {
            return false;
        };
        if frames == 0
            || frames > MAX_DUPLEX_FRAMES
            || left_out.len() != frames
            || right_out.len() != frames
        {
            return false;
        }
        let mut captured_first = None;
        if let [Some(left_in), Some(right_in)] = input
            && left_in.len() == frames
            && right_in.len() == frames
        {
            if self.app_capture.as_ref().is_none_or(|app| app.routed()) {
                let capture = self
                    .app_capture
                    .as_ref()
                    .map_or(&*self.capture, |app| app.monitor());
                captured_first = Some(capture.next_index());
                for (&left, &right) in left_in.iter().zip(right_in) {
                    capture.write(StereoFrame { left, right });
                }
            }
        } else if self.app_capture.is_none() {
            return false;
        }
        let interleaved = &mut self.interleaved[..frames * 2];
        let health = &self.telemetry.health;
        health
            .last_buffer_frames
            .store(frames as u32, std::sync::atomic::Ordering::Relaxed);
        health.guarded_process(&mut self.render, interleaved, 2);
        if let Some(app) = &self.app_capture {
            if let Some(first) = captured_first
                && !health.panicked.load(std::sync::atomic::Ordering::Relaxed)
            {
                app.publish(now_ns, first, self.telemetry.live_clock());
            } else {
                app.break_capture();
            }
        }
        for ((left, right), frame) in left_out
            .iter_mut()
            .zip(right_out)
            .zip(interleaved.chunks_exact(2))
        {
            *left = frame[0];
            *right = frame[1];
        }
        true
    }

    fn break_capture(&self) {
        if let Some(app) = &self.app_capture {
            app.break_capture();
        }
    }
}

// The native binding below is an experimental control-thread entry point. It is
// deliberately not registered with the application's device selector.
mod native {
    use super::*;
    use pipewire::{context::ContextRc, main_loop::MainLoopRc, properties::properties, spa, sys};
    use std::{
        cell::UnsafeCell,
        ffi::c_void,
        os::{
            fd::{FromRawFd, OwnedFd},
            unix::ffi::OsStrExt,
        },
        path::Path,
        ptr,
        sync::atomic::{AtomicBool, AtomicU64, Ordering},
    };

    pub(super) fn connect_remote(remote: &Path) -> Result<OwnedFd, String> {
        if !remote.is_absolute() {
            return Err("PipeWire remote socket must be an absolute path".into());
        }
        // SAFETY: zero is a valid initial sockaddr_un, and we initialize the family and path.
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        let path = remote.as_os_str().as_bytes();
        if path.len() >= address.sun_path.len() || path.contains(&0) {
            return Err("invalid PipeWire socket path".into());
        }
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (byte, dest) in path.iter().zip(&mut address.sun_path) {
            *dest = *byte as libc::c_char;
        }
        // SAFETY: no borrowed storage is passed to socket, and ownership of a valid fd is unique.
        let raw = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                0,
            )
        };
        let connection_error = || {
            format!(
                "PipeWire remote connection failed: {}",
                std::io::Error::last_os_error()
            )
        };
        if raw < 0 {
            return Err(connection_error());
        }
        // SAFETY: raw is the new socket descriptor, owned here even if connect fails.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let len =
            (std::mem::offset_of!(libc::sockaddr_un, sun_path) + path.len() + 1) as libc::socklen_t;
        // SAFETY: address contains len valid bytes. The local nonblocking connection either
        // succeeds immediately or is treated as unavailable, including a full listen backlog.
        if unsafe { libc::connect(raw, (&raw const address).cast(), len) } < 0 {
            return Err(connection_error());
        }
        Ok(fd)
    }

    struct CallbackData {
        realtime: UnsafeCell<NativeBufferProcessor>,
        ports: [*mut c_void; 4],
        rate: u32,
        quantum: AtomicU64,
        bad_rate: AtomicU64,
        callback_observed: AtomicBool,
        startup_error: AtomicU64,
        invalid_output: AtomicBool,
        unsupported_output_recycles: AtomicU64,
        #[cfg(feature = "rt-guard")]
        allocation_violation: AtomicBool,
    }

    /// Preallocated processing used by the PipeWire callback.
    #[doc(hidden)]
    pub struct NativeBufferProcessor {
        processor: DuplexProcessor,
        input: Box<[[f32; MAX_DUPLEX_FRAMES]; 2]>,
        output: Box<[[f32; MAX_DUPLEX_FRAMES]; 2]>,
        graph_end: Option<u64>,
    }

    impl NativeBufferProcessor {
        #[doc(hidden)]
        pub fn new(
            graph: AudioGraph,
            opened_ns: u64,
        ) -> (Self, Controller, Arc<RecordingMonitor>, Arc<StartupTiming>) {
            let (processor, controller, capture, timing) = DuplexProcessor::new(graph, opened_ns);
            (
                Self {
                    processor,
                    input: Box::new([[0.0; MAX_DUPLEX_FRAMES]; 2]),
                    output: Box::new([[0.0; MAX_DUPLEX_FRAMES]; 2]),
                    graph_end: None,
                },
                controller,
                capture,
                timing,
            )
        }

        /// Process server-owned planar buffers without creating references to them.
        ///
        /// # Safety
        /// Every non-null buffer must be valid for `size` aligned f32 samples;
        /// output buffers must be writable and server memory may alias other ports.
        /// No other thread may access this processor during the call.
        #[doc(hidden)]
        pub unsafe fn process_buffers(
            &mut self,
            buffers: [*mut f32; 4],
            size: usize,
            rate_ok: bool,
            now: u64,
        ) {
            self.processor
                .timing
                .on_callback(&mut self.processor.first_callback, now);
            let byte_count = size.checked_mul(std::mem::size_of::<f32>());
            let output_ranges_disjoint = byte_count
                .and_then(|len| {
                    let a = buffers[2] as usize;
                    let b = buffers[3] as usize;
                    Some(a.checked_add(len)? <= b || b.checked_add(len)? <= a)
                })
                .unwrap_or(false);
            let usable = rate_ok
                && (1..=MAX_DUPLEX_FRAMES).contains(&size)
                && buffers[2..].iter().all(|p| !p.is_null())
                && output_ranges_disjoint;
            let input_usable = buffers[..2].iter().all(|p| !p.is_null());
            if usable {
                for (channel, &source) in buffers[..2].iter().enumerate().filter(|_| input_usable) {
                    // SAFETY: the caller validated the readable span. Scratch
                    // storage is disjoint from all server-owned buffers.
                    unsafe {
                        ptr::copy_nonoverlapping(source, self.input[channel].as_mut_ptr(), size)
                    };
                }
                let [left_in, right_in] = &*self.input;
                let [left_out, right_out] = &mut *self.output;
                self.processor.process(
                    size,
                    [
                        input_usable.then(|| &left_in[..size]),
                        input_usable.then(|| &right_in[..size]),
                    ],
                    [Some(&mut left_out[..size]), Some(&mut right_out[..size])],
                    now,
                );
            } else {
                self.processor.break_capture();
            }
            for (channel, &dest) in buffers[2..].iter().enumerate() {
                if !dest.is_null() {
                    // SAFETY: the caller validated the writable span. Copying
                    // sequentially from scratch also handles aliases between ports.
                    unsafe {
                        if usable {
                            ptr::copy_nonoverlapping(self.output[channel].as_ptr(), dest, size);
                        } else {
                            ptr::write_bytes(dest, 0, size);
                        }
                    }
                }
            }
        }
    }

    /// Holds a dequeued buffer until its mapped audio and metadata are finished.
    struct PortBuffer {
        port: *mut c_void,
        buffer: ptr::NonNull<sys::pw_buffer>,
    }

    impl PortBuffer {
        /// The port must belong to this filter and be used on its process thread.
        unsafe fn dequeue(port: *mut c_void) -> Option<Self> {
            // SAFETY: the caller supplies a live port on this filter's RT thread.
            let buffer = ptr::NonNull::new(unsafe { sys::pw_filter_dequeue_buffer(port) })?;
            Some(Self { port, buffer })
        }

        fn plane(&self) -> Option<spa::sys::spa_data> {
            // SAFETY: PipeWire owns both descriptors and keeps them alive while
            // the enclosing buffer is dequeued. Copy metadata without borrowing
            // the sample memory, which may be shared between ports.
            unsafe {
                let buffer = self.buffer.as_ref().buffer.as_ref()?;
                if buffer.n_datas != 1 {
                    return None;
                }
                buffer.datas.as_ref().copied()
            }
        }

        fn input(&self, bytes: u32) -> *mut f32 {
            let Some(plane) = self.plane() else {
                return ptr::null_mut();
            };
            // SAFETY: the chunk metadata belongs to the dequeued plane and
            // remains valid until the buffer is returned to PipeWire.
            let Some(chunk) = (unsafe { plane.chunk.as_ref() }) else {
                return ptr::null_mut();
            };
            if plane.maxsize == 0
                || chunk.size < bytes
                || chunk.stride != size_of::<f32>() as i32
                || chunk.flags
                    & (spa::sys::SPA_CHUNK_FLAG_CORRUPTED | spa::sys::SPA_CHUNK_FLAG_EMPTY) as i32
                    != 0
            {
                return ptr::null_mut();
            }
            Self::samples(plane, chunk.offset % plane.maxsize, bytes)
        }

        fn output(&self, bytes: u32) -> Option<ptr::NonNull<f32>> {
            let plane = self.plane()?;
            let samples = ptr::NonNull::new(Self::samples(plane, 0, bytes))?;
            // SAFETY: output metadata is writable while its buffer is dequeued.
            let chunk = unsafe { plane.chunk.as_mut()? };
            *chunk = spa::sys::spa_chunk {
                offset: 0,
                size: bytes,
                stride: size_of::<f32>() as i32,
                flags: 0,
            };
            Some(samples)
        }

        /// Mark a dequeued output buffer empty before returning it to PipeWire.
        ///
        /// PipeWire places one output buffer in its internal dequeued list
        /// before invoking the callback. Unsupported quanta must return that
        /// buffer too, while an empty chunk prevents stale samples from being
        /// submitted to downstream nodes.
        fn empty_output(&self) -> bool {
            let Some(plane) = self.plane() else {
                return false;
            };
            // SAFETY: output metadata is writable while its buffer is dequeued.
            let Some(chunk) = (unsafe { plane.chunk.as_mut() }) else {
                return false;
            };
            *chunk = spa::sys::spa_chunk {
                offset: 0,
                size: 0,
                stride: size_of::<f32>() as i32,
                flags: spa::sys::SPA_CHUNK_FLAG_EMPTY as i32,
            };
            true
        }

        /// Dequeue and recycle one output buffer without exposing stale data.
        /// `None` means the port has no buffer yet, which is normal before a
        /// downstream link is established. `Some(false)` means a dequeued
        /// buffer had unusable metadata and must remain withheld.
        fn dequeue_empty_output(port: *mut c_void) -> Option<bool> {
            // SAFETY: the caller supplies the live output port on its RT thread.
            let buffer = (unsafe { Self::dequeue(port) })?;
            if buffer.empty_output() {
                drop(buffer);
                Some(true)
            } else {
                // Do not queue a buffer whose chunk metadata could still expose
                // old samples. The latched fault asks the control thread to
                // close the filter and release this dequeued storage.
                std::mem::forget(buffer);
                Some(false)
            }
        }

        /// A malformed output must not become HAVE_DATA. PipeWire releases its
        /// storage when it removes the port buffers, even if it is still dequeued.
        unsafe fn dequeue_output(
            port: *mut c_void,
            bytes: u32,
        ) -> Result<Option<(Self, ptr::NonNull<f32>)>, ()> {
            // SAFETY: the caller supplies the live output port on its RT thread.
            let Some(buffer) = (unsafe { Self::dequeue(port) }) else {
                return Ok(None);
            };
            if let Some(samples) = buffer.output(bytes) {
                Ok(Some((buffer, samples)))
            } else {
                std::mem::forget(buffer);
                Err(())
            }
        }

        fn samples(plane: spa::sys::spa_data, offset: u32, bytes: u32) -> *mut f32 {
            if plane.data.is_null() || bytes == 0 || bytes > plane.maxsize.saturating_sub(offset) {
                return ptr::null_mut();
            }
            let samples = plane
                .data
                .cast::<u8>()
                .wrapping_add(offset as usize)
                .cast::<f32>();
            if samples.is_aligned() {
                samples
            } else {
                ptr::null_mut()
            }
        }
    }

    impl Drop for PortBuffer {
        fn drop(&mut self) {
            // SAFETY: dequeue supplied this buffer for this port. Neither the
            // buffer nor its audio memory is accessed after it is queued back.
            unsafe { sys::pw_filter_queue_buffer(self.port, self.buffer.as_ptr()) };
        }
    }

    #[cfg(test)]
    #[test]
    fn mapped_plane_accepts_only_aligned_samples_inside_its_capacity() {
        let mut samples = [0.0_f32; 4];
        let plane = spa::sys::spa_data {
            type_: 0,
            flags: 0,
            fd: -1,
            mapoffset: 0,
            maxsize: size_of_val(&samples) as u32,
            data: samples.as_mut_ptr().cast(),
            chunk: ptr::null_mut(),
        };
        assert_eq!(
            PortBuffer::samples(plane, 4, 12),
            samples.as_mut_ptr().wrapping_add(1)
        );
        assert!(PortBuffer::samples(plane, 4, 16).is_null());
        assert!(PortBuffer::samples(plane, 1, 4).is_null());
        assert!(PortBuffer::samples(plane, 16, 4).is_null());
        assert!(PortBuffer::samples(plane, 0, 0).is_null());
    }

    unsafe extern "C" fn process(data: *mut c_void, position: *mut spa::sys::spa_io_position) {
        // SAFETY: the event table receives live filter userdata and its current clock.
        let run = || unsafe { process_callback(data, position) };
        #[cfg(feature = "rt-guard")]
        {
            let before = assert_no_alloc::violation_count();
            assert_no_alloc::assert_no_alloc(run);
            if !data.is_null() && assert_no_alloc::violation_count() != before {
                // SAFETY: PipeWire retains the userdata until the callback returns.
                let state = unsafe { &*data.cast::<CallbackData>() };
                state.allocation_violation.store(true, Ordering::Release);
            }
        }
        #[cfg(not(feature = "rt-guard"))]
        run();
    }

    unsafe fn process_callback(data: *mut c_void, position: *mut spa::sys::spa_io_position) {
        if data.is_null() || position.is_null() {
            return;
        }
        // SAFETY: PipeWire serializes process calls for this filter; its owner
        // retains the boxed userdata until after the filter is destroyed.
        let state = unsafe { &*data.cast::<CallbackData>() };
        // SAFETY: PipeWire serializes this filter's processing callbacks; no
        // control-thread code accesses the contents of this UnsafeCell.
        let rt = unsafe { &mut *state.realtime.get() };
        // SAFETY: PipeWire provides a valid clock snapshot for this callback.
        let clock = unsafe { &(*position).clock };
        let now = crate::health::monotonic_ns();
        if rt.processor.app_capture.is_some()
            && rt
                .graph_end
                .replace(clock.position.wrapping_add(clock.duration))
                .is_some_and(|end| end != clock.position)
        {
            rt.processor.break_capture();
        }
        let rate_ok = u64::from(clock.rate.num) * u64::from(state.rate)
            == u64::from(clock.rate.denom)
            && clock.rate.num != 0;
        state.quantum.store(clock.duration, Ordering::Relaxed);
        if !rate_ok {
            state.bad_rate.store(1, Ordering::Relaxed);
        }
        let first = rt.processor.first_callback;
        rt.processor
            .timing
            .on_callback(&mut rt.processor.first_callback, now);
        if first {
            state.callback_observed.store(true, Ordering::Release);
        }
        let [left_in, right_in, left_out, right_out] = state.ports;
        let input = [left_in, right_in].map(|port| {
            // SAFETY: all ports belong to the live filter on its RT thread.
            unsafe { PortBuffer::dequeue(port) }
        });
        if state.invalid_output.load(Ordering::Relaxed) {
            rt.processor.break_capture();
            return;
        }
        let Some(size) = usize::try_from(clock.duration)
            .ok()
            .filter(|size| (1..=MAX_DUPLEX_FRAMES).contains(size))
        else {
            rt.processor.break_capture();
            // PipeWire pre-dequeues one output buffer per output port before
            // invoking this callback. Return both buffers explicitly so an
            // unsupported quantum cannot exhaust the output pool. Empty
            // chunks keep the preceding block from being submitted.
            let mut recycled = true;
            let mut saw_output = false;
            let mut malformed = false;
            for port in [left_out, right_out] {
                match PortBuffer::dequeue_empty_output(port) {
                    Some(true) => {
                        saw_output = true;
                    }
                    Some(false) => {
                        saw_output = true;
                        recycled = false;
                        malformed = true;
                    }
                    None => {
                        recycled = false;
                    }
                }
            }
            if malformed {
                state.invalid_output.store(true, Ordering::Release);
            } else if saw_output && recycled {
                state
                    .unsupported_output_recycles
                    .fetch_add(1, Ordering::Relaxed);
            }
            return;
        };
        let bytes = (size * size_of::<f32>()) as u32;
        let output = [left_out, right_out].map(|port| {
            // SAFETY: these are live output ports on the filter's RT thread.
            match unsafe { PortBuffer::dequeue_output(port, bytes) } {
                Ok(buffer) => buffer,
                Err(()) => {
                    // Report the invalid mapping to the control thread. Later
                    // callbacks leave the output pool alone until the filter is closed.
                    state.invalid_output.store(true, Ordering::Release);
                    None
                }
            }
        });
        let input_samples = input.each_ref().map(|buffer| {
            buffer
                .as_ref()
                .map_or(ptr::null_mut(), |buf| buf.input(bytes))
        });
        let output_samples = output.each_ref().map(|buffer| {
            buffer
                .as_ref()
                .map_or(ptr::null_mut(), |(_, samples)| samples.as_ptr())
        });
        let samples = [
            input_samples[0],
            input_samples[1],
            output_samples[0],
            output_samples[1],
        ];
        // SAFETY: each non-null pointer has the checked capacity and alignment,
        // and its buffer stays dequeued until after the copy. The RT state is
        // exclusively owned by this callback.
        unsafe { rt.process_buffers(samples, size, rate_ok, now) };
    }

    static EVENTS: sys::pw_filter_events = sys::pw_filter_events {
        version: sys::PW_VERSION_FILTER_EVENTS,
        destroy: None,
        state_changed: Some(state_changed),
        io_changed: None,
        param_changed: None,
        add_buffer: None,
        remove_buffer: None,
        process: Some(process),
        drained: None,
        command: None,
    };

    unsafe extern "C" fn state_changed(
        data: *mut c_void,
        _old: sys::pw_filter_state,
        state: sys::pw_filter_state,
        error: *const std::ffi::c_char,
    ) {
        if data.is_null() {
            return;
        }
        // SAFETY: registered userdata remains live through filter destruction.
        let data = unsafe { &*data.cast::<CallbackData>() };
        if state == sys::pw_filter_state_PW_FILTER_STATE_ERROR || !error.is_null() {
            data.startup_error.store(1, Ordering::Release);
        }
    }

    struct RawFilter(*mut sys::pw_filter);
    impl Drop for RawFilter {
        fn drop(&mut self) {
            // SAFETY: local construction guard owns an untransferred filter.
            unsafe { sys::pw_filter_destroy(self.0) }
        }
    }
    impl RawFilter {
        fn into_raw(self) -> *mut sys::pw_filter {
            let this = std::mem::ManuallyDrop::new(self);
            this.0
        }
    }

    /// Experimental filter, kept on the PipeWire control-loop thread.
    /// Callers must iterate the owning loop and impose their own deadlines.
    pub struct NativeDuplex {
        filter: *mut sys::pw_filter,
        data: *mut CallbackData,
        listener: *mut spa::sys::spa_hook,
        _core: pipewire::core::CoreRc,
        _context: ContextRc,
        _loop: MainLoopRc,
    }

    impl Drop for NativeDuplex {
        fn drop(&mut self) {
            // SAFETY: the raw allocations are kept at their registered addresses
            // until destroy has quiesced callbacks and detached the listener.
            unsafe {
                sys::pw_filter_destroy(self.filter);
                drop(Box::from_raw(self.data));
                drop(Box::from_raw(self.listener));
            }
        }
    }

    impl NativeDuplex {
        /// Creates and owns a core connected to the specified absolute Unix socket.
        /// Thread-loop cores are not accepted because their operations require locking.
        pub fn open(
            event_loop: MainLoopRc,
            remote: &Path,
            graph: AudioGraph,
            frames: u32,
            fixed: bool,
        ) -> Result<(Self, Controller, Arc<RecordingMonitor>, Arc<StartupTiming>), String> {
            Self::open_inner(event_loop, remote, graph, frames, fixed, None)
        }

        pub(super) fn open_app(
            event_loop: MainLoopRc,
            remote: &Path,
            graph: AudioGraph,
            frames: u32,
            fixed: bool,
            capture: Arc<PipeWireCapture>,
        ) -> Result<(Self, Controller, Arc<StartupTiming>), String> {
            let (filter, controller, _, timing) =
                Self::open_inner(event_loop, remote, graph, frames, fixed, Some(capture))?;
            Ok((filter, controller, timing))
        }

        fn open_inner(
            event_loop: MainLoopRc,
            remote: &Path,
            graph: AudioGraph,
            frames: u32,
            fixed: bool,
            app_capture: Option<Arc<PipeWireCapture>>,
        ) -> Result<(Self, Controller, Arc<RecordingMonitor>, Arc<StartupTiming>), String> {
            let rate = graph.sample_rate();
            if frames == 0 || frames as usize > MAX_DUPLEX_FRAMES || rate == 0 {
                return Err("invalid requested rate or quantum".into());
            }
            let socket = connect_remote(remote)?;
            let (mut processor, controller, capture, timing) =
                NativeBufferProcessor::new(graph, crate::health::monotonic_ns());
            processor.processor.app_capture = app_capture;
            let mut data = Box::new(CallbackData {
                realtime: UnsafeCell::new(processor),
                ports: [ptr::null_mut(); 4],
                rate,
                quantum: AtomicU64::new(0),
                bad_rate: AtomicU64::new(0),
                callback_observed: AtomicBool::new(false),
                startup_error: AtomicU64::new(0),
                invalid_output: AtomicBool::new(false),
                unsupported_output_recycles: AtomicU64::new(0),
                #[cfg(feature = "rt-guard")]
                allocation_violation: AtomicBool::new(false),
            });
            let context = ContextRc::new(&event_loop, None).map_err(|e| e.to_string())?;
            let core = context
                .connect_fd_rc(socket, None)
                .map_err(|e| format!("PipeWire remote connection failed: {e}"))?;
            let latency = format!("{frames}/{rate}");
            let mut props = properties! { "node.name" => "Rusty", "media.role" => "Production", "node.latency" => latency.as_str(), "node.always-process" => "true" };
            if fixed {
                let requested = frames.to_string();
                props.insert("node.lock-quantum", "true");
                props.insert("node.force-quantum", requested.as_str());
            }
            // SAFETY: the core is live, and ownership of props passes to PipeWire.
            let filter = unsafe {
                sys::pw_filter_new(core.as_raw_ptr(), c"Rusty".as_ptr(), props.into_raw())
            };
            if filter.is_null() {
                return Err("filter creation failed".into());
            }
            let filter = RawFilter(filter);
            for (index, (direction, name)) in [
                (sys::PW_DIRECTION_INPUT, "in_1"),
                (sys::PW_DIRECTION_INPUT, "in_2"),
                (sys::PW_DIRECTION_OUTPUT, "out_FL"),
                (sys::PW_DIRECTION_OUTPUT, "out_FR"),
            ]
            .into_iter()
            .enumerate()
            {
                let props =
                    properties! { "format.dsp" => "32 bit float mono audio", "port.name" => name };
                // SAFETY: filter is live and inactive; properties transfer to PipeWire.
                let port = unsafe {
                    sys::pw_filter_add_port(
                        filter.0,
                        direction,
                        sys::pw_filter_port_flags_PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                        16,
                        props.into_raw(),
                        ptr::null_mut(),
                        0,
                    )
                };
                if port.is_null() {
                    return Err(format!("port creation failed: {name}"));
                }
                data.ports[index] = port;
            }
            // SAFETY: the C hook is plain storage initialized by add_listener.
            let listener: Box<spa::sys::spa_hook> = Box::new(unsafe { std::mem::zeroed() });
            let data = Box::into_raw(data);
            let listener = Box::into_raw(listener);
            // SAFETY: the boxed hook and userdata have stable addresses and
            // outlive the filter, as does the static event table.
            unsafe { sys::pw_filter_add_listener(filter.0, listener, &EVENTS, data.cast()) };
            let filter = filter.into_raw();
            let native = Self {
                filter,
                data,
                listener,
                _core: core,
                _context: context,
                _loop: event_loop,
            };
            // SAFETY: filter, ports and callback userdata are fully initialized.
            let result = unsafe {
                sys::pw_filter_connect(
                    native.filter,
                    sys::pw_filter_flags_PW_FILTER_FLAG_RT_PROCESS,
                    ptr::null_mut(),
                    0,
                )
            };
            if result < 0 {
                return Err(format!("filter connect failed: {result}"));
            }
            Ok((native, controller, capture, timing))
        }
        /// Last callback quantum, or zero while waiting.
        pub fn quantum(&self) -> u64 {
            // SAFETY: the callback data is boxed and leaked in open_inner() and freed only in NativeDuplex::drop,
            // after pw_filter_destroy has stopped the callbacks. self keeps it alive, and quantum is an atomic.
            unsafe { (*self.data).quantum.load(Ordering::Relaxed) }
        }
        /// Synchronizes first-callback timing and clock status for startup polling.
        pub fn callback_observed(&self) -> bool {
            // SAFETY: the filter retains its callback data until destruction.
            unsafe { (*self.data).callback_observed.load(Ordering::Acquire) }
        }
        /// A mismatched graph clock was observed and output was silenced.
        pub fn incompatible_rate(&self) -> bool {
            unsafe { (*self.data).bad_rate.load(Ordering::Relaxed) != 0 }
        }
        /// True when PipeWire reports an asynchronous filter startup error.
        pub fn startup_error(&self) -> bool {
            // SAFETY: same owner and lifetime as quantum above. startup_error is an atomic.
            unsafe { (*self.data).startup_error.load(Ordering::Acquire) != 0 }
        }
        /// A mapped output was invalid. The control thread should close the filter.
        pub fn invalid_output(&self) -> bool {
            // SAFETY: the filter retains its callback data until destruction.
            unsafe { (*self.data).invalid_output.load(Ordering::Acquire) }
        }
        /// Number of unsupported callbacks whose paired output buffers were
        /// emptied and returned to PipeWire.
        #[doc(hidden)]
        pub fn unsupported_output_recycles(&self) -> u64 {
            // SAFETY: the filter retains its callback data until destruction.
            unsafe {
                (*self.data)
                    .unsupported_output_recycles
                    .load(Ordering::Acquire)
            }
        }
        #[cfg(feature = "rt-guard")]
        #[doc(hidden)]
        pub fn allocation_violation(&self) -> bool {
            // SAFETY: the filter retains its callback data until destruction.
            unsafe { (*self.data).allocation_violation.load(Ordering::Acquire) }
        }
        /// Current PipeWire filter state, queried on the owning control thread.
        pub fn state(&self) -> i32 {
            // SAFETY: the live filter is queried only on its owning loop thread.
            unsafe { sys::pw_filter_get_state(self.filter, ptr::null_mut()) }
        }
        /// PipeWire node ID, or its invalid sentinel while pending.
        pub fn node_id(&self) -> u32 {
            // SAFETY: the filter is live on its owning loop thread.
            unsafe { sys::pw_filter_get_node_id(self.filter) }
        }

        pub(super) fn core(&self) -> &pipewire::core::CoreRc {
            &self._core
        }
    }
}

pub use native::{NativeBufferProcessor, NativeDuplex};
