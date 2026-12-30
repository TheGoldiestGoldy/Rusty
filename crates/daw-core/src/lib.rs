// SPDX-License-Identifier: GPL-3.0-or-later
//! Musical-domain primitives. This crate never runs untrusted plugins and has no audio I/O.
//! Mutable edit history stays off the eventual real-time audio callback.
#![forbid(unsafe_code)]

pub mod beat_fx;
pub mod chord_dictionary;
pub mod commands;
pub mod content;
pub mod controllers;
pub mod device_rack;
pub mod drum_rack;
pub mod groove;
pub mod instruments;
pub mod library_index;
pub mod lnf1_params;
pub mod mastering;
pub mod mastering_assist;
#[cfg(test)]
mod mastering_assist_tests;
pub mod meter;
pub mod midi_file;
pub mod midi_map;
pub mod migrate;
pub mod mix_plan;
pub mod model;
pub mod multisampler;
pub mod native_params;
pub mod note_tools;
pub mod params;
pub mod plugin_state;
pub mod preset;
pub mod preview;
pub mod rack_params;
pub mod recorded;
pub mod sampler;
pub mod sampler_params;
pub mod scales;
pub mod session;
pub mod session_capture;
pub mod sfz;

pub mod snapshot;
pub mod spatial_fx;
pub mod time;
pub mod utility;
pub mod warp_edit;

pub use beat_fx::{
    AutoPanMode, AutoPanParams, BeatFxParams, DelaySync, FilterMode, FlangerParams, LfoShape,
    LfoSync, ModShape, PhaserParams, SatCurve, choice_at, choice_index,
};
pub use commands::{Command, CommandError, RenameProject, UndoStack};
pub use controllers::{
    COMMON_CONTROLLERS, CONTROLLER_RESOLUTION_TICKS, ClipResetNote, ControllerEvent,
    ControllerLane, ControllerPoint, ControllerTarget, DEFAULT_PITCH_BEND_RANGE,
    clip_controller_events, clip_note_reset_events, clip_note_reset_events_for_notes,
    clip_release_reset_events, clip_release_reset_events_for_notes, clip_reset_events,
    clip_reset_events_for_notes, controller_reset_rest, effective_clip_reset_notes,
    pitch_bend_range_rpn,
};
pub use drum_rack::{
    DRUM_FIRST_NOTE, DRUM_PADS, DRUM_RACK_BANK, DrumPad, DrumRackState, PadRegion, SAMPLER_BANK,
    SampleRef,
};
pub use groove::{
    ClipGroove, GrooveGrid, GroovePlan, GrooveSettings, GrooveTemplate, GroovedNote, PitchGrooves,
    commit_groove, groove_clip_notes,
};
pub use instruments::{
    BuiltinInstrument, DEFAULT_PRESET, EPN1_BANK, FM1_BANK, InstrumentCategory, InstrumentPreset,
    JUNE6_BANK, LDR3_BANK, LNF1_BANK, NATIVE_DEVICES, NativeDeviceInfo, PNO1_BANK, PRESETS,
    SYN1_BANK, TINES73_BANK, native_device, resolve_preset,
};
pub use mastering::{
    AppliedRecipe, MAX_SERIAL_EFFECTS, MasteringRecipe, MasteringRecipeDef, RecipeControlDef,
    RecipeDestination, RecipeMapping, RecipeModuleDef, RecipePlan, RecipeTarget,
    apply_master_variation, apply_recipe, apply_recipe_control, destination_label,
    master_chain_preset, master_variation_effects, plan_recipe, read_recipe_control,
    recipe_effects,
};
pub use midi_file::{ExportMidiTrack, ImportedMidi, ImportedMidiTrack, export_midi, import_midi};
pub use migrate::{CURRENT_SCHEMA_VERSION, LoadedProject, load_project_bytes, project_to_json};
pub use model::{
    AbSide, ArrangementLoop, AudioClip, AutomationBend, AutomationLane, AutomationPoint,
    AutomationSegment, AutomationTarget, BuiltinEffect, BuiltinEffectKind, ClapLiveInsert, Clip,
    ClipEnvelope, ClipKind, CrossfadeCurve, DeviceAbSide, FrozenRender, MAX_RETURNS, Marker,
    MasterChannel, MidiClip, MidiEffect, MidiEffectKind, MidiNote, Project, RecordInputChannels,
    SidechainConfig, StepPerformance, TakeLane, TimelineColor, Track, TrackDeviceChain,
    TrackEffectRef, TrackEffectSlot, TrackKind, TrackSend, WARP_ENGINE_REV, WarpAnchor, WarpMap,
    WarpMode, WarpSettings, thinned_envelope_points,
};
pub use multisampler::{MULTISAMPLER_BANK, MultiSamplerState};
pub use note_tools::{
    ArpeggioPattern, ChordKind, EuclideanNotePattern, FlamDirection, QuantizePart,
    QuantizeSettings, RandomizeOptions, StrumDirection, arpeggiate, chop, chord_name, chord_stamp,
    euclidean_notes, euclidean_rhythm, flam, glue_adjacent, invert, legato, quantize, randomize,
    reverse, scale_length, set_length, strum, transpose_in_scale,
};
pub use params::{
    EFFECT_PARAM_COUNT, EffectParam, INSTRUMENT_DEVICE, MIXER_DEVICE, ParamId, ParamInfo,
    effect_params, midi_effect_param_info, midi_effect_params, track_params,
};
pub use plugin_state::{
    FORMAT_CLAP, FORMAT_VST3, MAX_PLUGIN_STATE_BYTES, PLUGIN_STATE_VERSION, PluginStateBlob,
};
pub use preset::{
    DevicePreset, FactoryPreset, PresetBlob, PresetFamily, PresetFavourites, PresetParam,
    PresetStore, StoredPreset, apply_effect_preset, apply_instrument_preset,
    apply_midi_effect_preset, apply_plugin_preset, effect_device_kind, effect_kind_from_slug,
    effect_kind_slug, effect_preset, factory_effect_preset, factory_effect_preset_count,
    factory_effect_presets, factory_preset_id, instrument_device_kind, instrument_preset,
    midi_device_kind, midi_effect_preset, midi_kind_from_slug, midi_kind_slug, plugin_device_kind,
    plugin_preset,
};
pub use preview::{PreviewItem, PreviewManifest, PreviewPhrase, PreviewRole};
pub use sampler::{
    FilterSlope, LfoTarget, RoundRobinMode, SamplerFilterType, SamplerSlice, SamplerState,
    SamplerZone,
};
pub use scales::{PitchClass, ScaleDefinition, ScaleMode};
pub use session::{
    ClipLaunch, FollowAction, FollowAfter, FollowStep, LaunchGrid, LaunchMode, LaunchQuantize,
    RepeatRate, SceneSetting, Session,
};
pub use snapshot::ProjectSnapshot;
pub use time::{MusicalTime, PPQ, Tempo, TempoMap, TimeError, TimeSignature};
pub use utility::{UtilityParams, UtilityPhase};
pub use warp_edit::WarpEditError;
