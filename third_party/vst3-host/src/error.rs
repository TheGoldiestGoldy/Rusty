//! Error types for the vst3-host library

use thiserror::Error;

/// Main error type for vst3-host operations.
///
/// Marked `#[non_exhaustive]`: match with a wildcard arm, as new variants may be added in
/// future versions without it being a breaking change.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum Error {
    /// Plugin file not found
    #[error("Plugin not found: {0}")]
    PluginNotFound(String),

    /// Failed to load plugin
    #[error("Failed to load plugin: {0}")]
    PluginLoadFailed(String),

    /// Plugin crashed during operation
    #[error("Plugin crashed")]
    PluginCrashed,

    /// Plugin operation timed out
    #[error("Plugin operation timed out")]
    PluginTimeout,

    /// Invalid parameter
    #[error("Invalid parameter: {0}")]
    InvalidParameter(String),

    /// Audio backend error
    #[error("Audio backend error: {0}")]
    AudioBackendError(String),

    /// MIDI error
    #[error("MIDI error: {0}")]
    MidiError(String),

    /// COM/VST3 interface error
    #[error("VST3 interface error: {0}")]
    InterfaceError(String),

    /// Process isolation error
    #[error("Process isolation error: {0}")]
    ProcessError(String),

    /// IO error
    #[error(transparent)]
    IoError(#[from] std::io::Error),

    /// The plugin's `process()` returned a failure code. Carries the raw tresult rather than a
    /// formatted `String` so returning it from the audio callback allocates nothing.
    #[error("Plugin process() failed: {0:#x}")]
    ProcessFailed(i32),

    /// The plugin is not currently active/processing. A unit variant for the same reason as
    /// [`Self::ProcessFailed`] — this is rejected on the audio path once per block while stopped.
    #[error("Plugin is not processing")]
    NotProcessing,

    /// A MIDI panic's note releases did not fit in the processor's input-event queue yet.
    ///
    /// The host keeps the note releases pending and retries once per processed block. The
    /// counters are plain integers so constructing this error on an audio callback allocates
    /// nothing; [`Display`](std::fmt::Display) formats the diagnostic only when a caller renders
    /// it. Direct callers still receive a descriptive error through the normal `Display`
    /// formatting.
    #[error(
        "VST3 input event queue cannot admit MIDI panic: requires {required} release events, {available} slots available"
    )]
    MidiPanicPending {
        /// Release events required for all tracked notes.
        required: usize,
        /// Input-event slots that were free when admission was attempted.
        available: usize,
    },

    /// The processor input-event queue rejected an event without more detail. A unit variant so
    /// this failure can be reported from an audio callback without allocating.
    #[error("VST3 input event queue full or event rejected")]
    InputQueueRejected,

    /// A single mapped MIDI controller resolves to more parameter assignments than the bounded
    /// staging capacity can ever admit in one block. This is permanent for that mapping, not
    /// transient backpressure; callbacks drop it and continue instead of deferring forever.
    #[error("VST3 mapped MIDI controller batch exceeds the bounded staging capacity")]
    MappingBatchTooLarge,

    /// The bounded queue of older mapped panic-controller reset batches is temporarily full.
    /// Existing batches remain retained; the panic command is transient and must be retried
    /// before younger controls instead of being dropped.
    #[error("VST3 mapped MIDI panic controller backlog is temporarily full")]
    MidiPanicBacklogFull,

    /// A note admission would exceed the bounded set of voices that can be released by one
    /// deferred panic snapshot. The command is permanently unadmittable at this point; callbacks
    /// drop it and continue the ring instead of deferring forever.
    #[error("VST3 note voice limit exceeds the bounded panic release capacity")]
    MidiVoiceLimitExceeded,

    /// Other errors
    #[error("{0}")]
    Other(String),
}

/// Convenient Result type alias
pub type Result<T> = std::result::Result<T, Error>;
