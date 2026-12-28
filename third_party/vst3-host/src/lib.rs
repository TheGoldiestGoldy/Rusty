//! # vst3-host
//!
//! A safe, simple, and lightweight Rust library for hosting VST3 plugins with audio
//! playback, MIDI, and advanced plugin compatibility features.
//!
//! The audio path is correctness-first, not yet lock-free/real-time-tuned — see the
//! [audio processing](https://docs.rs/vst3-host) notes for the current model and limits.
//!
//! ## Quick Start (Simple API)
//!
//! ```no_run
//! use vst3_host::simple;
//! use vst3_host::midi::MidiChannel;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Load a plugin with sensible defaults
//! let mut plugin = simple::load_plugin("/path/to/synth.vst3")?;
//!
//! // Start processing audio
//! plugin.start_processing()?;
//!
//! // Send a MIDI note
//! plugin.send_midi_note(60, 127, MidiChannel::Ch1)?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Advanced Usage (Full Control)
//!
//! ```no_run
//! use vst3_host::prelude::*;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Create a host with custom settings
//! let mut host = Vst3Host::builder()
//!     .sample_rate(48000.0)
//!     .block_size(256)
//!     .with_process_isolation(true)  // Crash protection
//!     .add_scan_path("./my-plugins")
//!     .build()?;
//!
//! // Load and configure plugin
//! let mut plugin = host.load_plugin("/path/to/plugin.vst3")?;
//! plugin.start_processing()?;
//!
//! // Real-time parameter automation
//! plugin.update_parameters(|update| {
//!     update.set(1, 0.5).set(2, 0.8);
//!     Ok(())
//! })?;
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]

pub mod audio;
pub mod error;
pub mod host;
pub mod midi;
pub mod parameters;
pub mod playback;
pub mod plugin;
pub mod realtime;
pub mod simple;
pub mod transport;
pub mod window;

pub mod discovery;

#[cfg(feature = "egui-widgets")]
pub mod embed;

#[cfg(feature = "cpal-backend")]
pub mod backends;

pub mod process_isolation;

#[cfg(feature = "midi-input")]
pub mod midi_input;

mod internal;

pub use audio::{
    read_wav, AudioBackend, AudioBuffers, AudioBusBuffer, AudioBusConfig, AudioBusLayout,
    AudioConfig, AudioLevels, AudioStream, BusArrangements, BusAudioBuffers, BusDirection,
    ChannelLevel, InputSource, MediaType, PeakMeter, RmsWindow, SignalSource, SpeakerArrangement,
};
pub use discovery::{
    discover_plugins_safe, get_detailed_plugin_info, list_audio_classes, probe_plugin_info_isolated,
    AudioClass, BusInfo, BusLayout, ClassInfo, DetailedPluginInfo, FactoryInfo, PluginReport, SafeDiscoveryReport,
    SafeDiscoverySkip, DEFAULT_PROBE_TIMEOUT,
};
#[cfg(feature = "egui-widgets")]
pub use embed::{EditorRect, EmbeddedEditor};
pub use error::{Error, Result};
pub use host::{DiscoveryProgress, ProbeResult, Vst3Host, Vst3HostBuilder};
pub use midi::{
    cc, KeyswitchInfo, MidiChannel, MidiController, MidiControllerAssignment, MidiEvent,
    NoteExpressionInfo, NoteExpressionType, NoteId, OutputEvent, PluginEvent, PluginEventData,
};
#[cfg(feature = "midi-input")]
pub use midi_input::{
    bind_to_handle, connect, list_midi_input_ports, MidiInputConnection, MidiInputPort,
};
pub use parameters::{
    AutomationCurve, AutomationPoint, Parameter, ParameterAutomation, ParameterChange,
};
pub use playback::{
    play_realtime_with_backend, play_with_backend, play_with_input_backend, AudioHandle, MidiSink,
    RtAudioHandle,
};
pub use plugin::{
    AutomationState, ContextMenuItem, DataExchangeBlock, HostNotification, OutputMidiConsumer,
    ParameterEdit, ParameterEditKind, Plugin, PluginInfo, PluginPreset, PluginUnit, ProcessMode,
    ProgramPitchName, ProgressKind, ProgressValue, RestartFlags, StateContext, TransportPosition,
    WindowHandle,
};
pub use realtime::{RealtimePluginRunner, RtControl};
pub use transport::{AutomationLane, BlockEvents, MidiClip, Timeline};
pub use window::PluginWindow;

/// Prelude module for convenient imports
pub mod prelude {
    pub use crate::{
        audio::{
            AudioBackend, AudioBuffers, AudioBusBuffer, AudioBusConfig, AudioBusLayout,
            AudioConfig, AudioLevels, AudioStream, BusArrangements, BusAudioBuffers, BusDirection,
            ChannelLevel, InputSource, MediaType, PeakMeter, RmsWindow, SignalSource,
            SpeakerArrangement,
        },
        // NOTE: `Result` is intentionally NOT re-exported here. A single-type-param
        // `Result<T>` alias in a glob prelude shadows `std::result::Result` and breaks
        // any `Result<T, E>` written by consumers. Use `vst3_host::Result` explicitly.
        error::Error,
        host::{DiscoveryProgress, Vst3Host, Vst3HostBuilder},
        midi::{
            cc, MidiChannel, MidiEvent, NoteExpressionInfo, NoteExpressionType, NoteId,
            OutputEvent, PluginEvent, PluginEventData,
        },
        parameters::{AutomationCurve, AutomationPoint, Parameter, ParameterAutomation},
        playback::{play_with_backend, AudioHandle},
        plugin::{
            AutomationState, ContextMenuItem, DataExchangeBlock, HostNotification,
            OutputEventConsumer, OutputMidiConsumer, ParameterEdit, ParameterEditKind, Plugin,
            PluginInfo, ProcessMode, ProgramPitchName, ProgressKind, ProgressValue, StateContext,
            WindowHandle,
        },
        transport::{AutomationLane, MidiClip, Timeline},
        window::PluginWindow,
    };

    #[cfg(feature = "cpal-backend")]
    pub use crate::backends::CpalBackend;

    #[cfg(feature = "midi-input")]
    pub use crate::midi_input::{MidiInputConnection, MidiInputPort};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_host_creation() {
        let host = Vst3Host::new();
        assert!(host.is_ok());
    }

    #[test]
    fn new_scans_default_paths_like_default() {
        // new() and Vst3Host::default() must agree on scan_default_paths (both scan).
        let via_new = Vst3Host::new().unwrap();
        assert!(
            via_new.scan_default_paths,
            "Vst3Host::new() should scan standard system paths"
        );
        assert_eq!(
            via_new.scan_default_paths,
            Vst3Host::default().scan_default_paths
        );
    }

    #[test]
    fn test_host_builder() {
        let host = Vst3Host::builder()
            .sample_rate(48000.0)
            .block_size(1024)
            .build();
        assert!(host.is_ok());

        let host = host.unwrap();
        assert_eq!(host.config().sample_rate, 48000.0);
        assert_eq!(host.config().block_size, 1024);
    }
}

/// Test-only thread-guarded logger used to prove audio callback paths emit no log records while
/// a capturing logger is enabled, without printing to stdout/stderr.
#[cfg(test)]
pub(crate) mod test_log {
    use log::{LevelFilter, Log, Metadata, Record};
    use std::cell::Cell;
    use std::sync::Once;

    thread_local! {
        static CAPTURING: Cell<bool> = const { Cell::new(false) };
        static RECORDS: Cell<usize> = const { Cell::new(0) };
    }

    struct CaptureLogger;

    impl Log for CaptureLogger {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            CAPTURING.try_with(Cell::get).unwrap_or(false)
        }

        fn log(&self, _record: &Record<'_>) {
            let _ = CAPTURING.try_with(|capturing| {
                if capturing.get() {
                    let _ = RECORDS.try_with(|records| records.set(records.get() + 1));
                }
            });
        }

        fn flush(&self) {}
    }

    static LOGGER: CaptureLogger = CaptureLogger;
    static INIT: Once = Once::new();

    fn init() {
        INIT.call_once(|| {
            let _ = log::set_logger(&LOGGER);
            log::set_max_level(LevelFilter::Trace);
        });
    }

    struct CaptureGuard;

    impl Drop for CaptureGuard {
        fn drop(&mut self) {
            let _ = CAPTURING.try_with(|capturing| capturing.set(false));
        }
    }

    /// Run `run` with a capturing logger enabled on the current thread only and return its result
    /// plus the number of log records emitted on that thread. Nothing is written to stdout or
    /// stderr; other test threads are unaffected.
    pub(crate) fn capture<R>(run: impl FnOnce() -> R) -> (R, usize) {
        init();
        let _ = CAPTURING.with(Cell::get);
        let _ = RECORDS.with(Cell::get);
        RECORDS.with(|records| records.set(0));
        CAPTURING.with(|capturing| capturing.set(true));
        let guard = CaptureGuard;
        let result = run();
        drop(guard);
        let records = RECORDS.try_with(Cell::get).unwrap_or(0);
        (result, records)
    }
}

/// Test-only thread-guarded allocation counter used to prove audio callback paths perform no
/// allocation, reallocation or free while armed on the test thread.
#[cfg(test)]
pub(crate) mod test_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// Allocation and free counts observed on the guarded test thread.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct AllocCounts {
        /// Heap allocations, zeroed allocations and reallocations observed.
        pub(crate) allocations: usize,
        /// Heap frees observed.
        pub(crate) frees: usize,
    }

    impl AllocCounts {
        /// Zero allocation/free counts.
        pub(crate) const ZERO: Self = Self {
            allocations: 0,
            frees: 0,
        };
    }

    thread_local! {
        static ARMED: Cell<bool> = const { Cell::new(false) };
        static COUNTS: Cell<AllocCounts> = const { Cell::new(AllocCounts::ZERO) };
    }

    fn record_allocation() {
        let _ = ARMED.try_with(|armed| {
            if armed.get() {
                let _ = COUNTS.try_with(|counts| {
                    let mut value = counts.get();
                    value.allocations += 1;
                    counts.set(value);
                });
            }
        });
    }

    fn record_free() {
        let _ = ARMED.try_with(|armed| {
            if armed.get() {
                let _ = COUNTS.try_with(|counts| {
                    let mut value = counts.get();
                    value.frees += 1;
                    counts.set(value);
                });
            }
        });
    }

    struct GuardedAllocator;

    unsafe impl GlobalAlloc for GuardedAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            record_allocation();
            // SAFETY: delegated unchanged to the system allocator.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            record_free();
            // SAFETY: delegated unchanged to the system allocator.
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            record_allocation();
            // SAFETY: delegated unchanged to the system allocator.
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            record_allocation();
            // SAFETY: delegated unchanged to the system allocator.
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: GuardedAllocator = GuardedAllocator;

    struct ArmedGuard;

    impl Drop for ArmedGuard {
        fn drop(&mut self) {
            let _ = ARMED.try_with(|armed| armed.set(false));
        }
    }

    /// Run `run` with allocation/free counting armed on the current thread only and return its
    /// result plus the observed counts.
    pub(crate) fn measure<R>(run: impl FnOnce() -> R) -> (R, AllocCounts) {
        // Warm both TLS slots while unarmed so first-touch cannot masquerade as an allocation.
        let _ = ARMED.with(|armed| armed.get());
        let _ = COUNTS.with(|counts| counts.get());
        COUNTS.with(|counts| counts.set(AllocCounts::ZERO));
        ARMED.with(|armed| armed.set(true));
        let guard = ArmedGuard;
        let result = run();
        drop(guard);
        let counts = COUNTS.with(|counts| counts.get());
        (result, counts)
    }
}
