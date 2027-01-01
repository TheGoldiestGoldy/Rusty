// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 2 native Linux audio engine. No WINE or proprietary plugin code.
//! Graph is compiled off-thread; one RT thread exclusively owns the render state.
pub mod alsa_reserve;
pub mod analysis;
pub mod arrangement_schedule;
pub mod audio_file;
pub mod beat_effects;
pub mod dither;
pub mod driver;
#[cfg(feature = "native-pipewire")]
pub mod driver_pipewire;
pub mod drum_mix;
pub mod drum_rack;
pub mod drum_synth;
pub mod effects;
pub mod engine;
pub mod graph;
pub mod health;
pub mod instruments;
pub mod live_midi;
pub mod live_plugin;
pub mod live_shm;
pub mod lnf1;
pub mod loudness;
pub mod mastering_analysis;
pub mod media;
pub mod midi_capture;
pub mod midi_clock;
pub mod midi_fx;
pub mod mix_scan;
pub mod monitor;
pub mod multisample;
pub mod native;
mod native_samples;
pub mod offline;
pub mod onset_flux;
pub mod parallel;
pub mod params;
pub mod plugin_editor;
mod plugin_moves;
pub mod plugin_params;
pub mod plugin_sandbox;
pub mod plugin_state_parts;
pub mod plugin_state_request;
pub mod preview_render;
pub mod process;
pub mod realtime;
mod recorded_drums;
pub mod sampler;
pub mod sequencer;
pub mod session;
pub mod sfz_file;
pub mod slicing;
pub mod spatial;
pub mod tempo;
pub mod track_capture;
mod transport_tail;

/// Canonical render quantum used by the shared warp schedule and adapter.
pub const WARP_QUANTUM: usize = daw_stretch::QUANTUM;

pub use arrangement_schedule::{
    ArrangementAction, ArrangementSchedule, AutomationCurve, AutomationParam, ScheduleCursor,
    TimedArrangementAction, TimedCommand,
};
pub use audio_file::{AudioLoadError, decode_to_source};
pub use daw_core::time::{MusicalTime, TempoMap};
pub use dither::Dither;
pub use driver::{AudioDriver, DriverConfig, DriverError, DriverInfo};
pub use drum_rack::{
    DrumPadParams, DrumRackHandle, DrumRackInstrument, DrumRackParams, DrumRackShared,
};
pub use engine::{
    Controller, EngineCommand, EngineTelemetry, MasterLoudness, NodePeaks, QueueError,
    RenderEngine, ScheduledCommand, ScopeRing, create_engine,
};
pub use graph::{
    AudioGraph, BeatSlice, BeatsLaneClip, ClipLane, ClipPlayback, GraphBuilder, GraphError,
    LaneClip, LaneClipPlacement, LaneClipSource, MAX_BLOCK, MAX_OUTPUT_PAIRS, MAX_WARP_SPEED,
    NodeKind, NodeSpec, OfflineLaneClip, Route, Source, StereoFrame, StreamedLaneClip,
    WarpMapPoint, WarpMode, WarpParams, WarpPlaybackMap, WarpedLaneClip, detect_beat_onsets,
};
pub use health::{StreamHealth, XrunDetector};
pub use instruments::{
    Instrument, SF16_PARTS, Sf16Instrument, Sf16Listen, Sf16PartState, Sf16Settings, SoundFontBank,
    SoundFontHandle, SoundFontInstrument, SoundFontTone, apply_tone, build_synth,
    build_synth_with_tone, load_sound_font,
};
pub use live_midi::{
    LIVE_MIDI_CAPACITY, LiveClock, LiveClockSnapshot, LiveMidiSender, TimedLiveMidi, live_clock_ns,
};
pub use lnf1::{
    LNF1_INSTRUMENT_BANK, Lnf1Instrument, Lnf1Page, Lnf1ParamHandle, Lnf1ParamId, Lnf1ParamSpec,
    Lnf1ParamStore, Lnf1Params, PARAM_SPECS,
};
pub use loudness::{LoudnessMeter, TruePeakMeter};
pub use midi_fx::{MidiFxChain, MidiFxEvent, MidiFxEventBuffer};
pub use multisample::{
    LoadProgress, MultiSampleSet, MultiSamplerHandle, MultiSamplerInstrument, MultiSamplerShared,
    load_multisample,
};
pub use native::{
    MAX_NATIVE_PARAMS, NativeCredit, NativeKind, NativePage, NativeParamHandle, NativeParamSpec,
    NativeParamStore, NativePreset, build_native_instrument,
};
pub use offline::{
    OFFLINE_BLOCK, OfflineRenderError, render_offline, render_offline_checked,
    render_offline_unclamped,
};
pub use params::EffectParams;
pub use sampler::{
    SamplerHandle, SamplerInstrument, SamplerParams, SamplerShared, SamplerZoneSample,
    SamplerZoneSet,
};
pub use sequencer::ArrangementSequencer;
