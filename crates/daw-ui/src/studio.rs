// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};

use crate::file_window::{Answer, FileWindow};
use daw_core::ClipEnvelope;
use daw_core::content::{AssetRecord, ContentLibrary, InstalledPack, content_root};
use daw_core::device_rack::{
    DeviceRack, MACRO_COUNT, MacroTarget, RackDevice, RackInstrument, RackKind, SELECTOR_PARAM,
};
use daw_core::device_rack::{MAX_RACK_CHAINS, MacroMapping, RackChain};
use daw_core::drum_rack::{DRUM_LAYER_OFFSET_RATE, DrumBank, DrumLayer, DrumLayerMode, DrumLayers};
use daw_core::library_index::{self as index, FileKind, Index, Length, Marks, Query};
use daw_core::mastering::{RecipeDestination, destination_label};
use daw_core::midi_map::{
    MidiControl, MidiLearnMode, MidiMapping, MidiMappingState, MidiOutRoute, MidiTakeover,
    MidiTarget, TransportAction,
};
use daw_core::model::ClapLiveInsert;
use daw_core::model::RecordInputChannels;
use daw_core::model::{AudioInputTap, TrackTapStage};
use daw_core::note_tools::{
    self, ChordKind, EuclideanNotePattern, duplicate_offset, note_end, ticks_for_ms,
};
use daw_core::plugin_state::{FORMAT_CLAP, FORMAT_VST3};
use daw_core::preview::{PreviewItem, PreviewManifest, instrument_id, kit_id, native_preset_id};
use daw_core::session::{LaunchGrid, MAX_SCENES};
use daw_core::session_capture::{
    CapturedMixerAction, CapturedMixerChannel, CapturedSessionMix, CapturedSessionMixerEvent,
    MAX_MIXER_EVENTS,
};
use daw_core::session_capture::{CapturedSessionClip, CapturedSessionCue};
use daw_core::spatial_fx::{FactoryIr, FdnVoice, ImpulseResponse, SpectrumSettings};
use daw_core::{AppliedRecipe, DevicePreset, MasteringRecipe, RecipeTarget};
use daw_core::{
    ArpeggioPattern, AudioClip, BuiltinEffect, BuiltinEffectKind, BuiltinInstrument,
    COMMON_CONTROLLERS, Clip, ClipKind, ControllerLane, ControllerPoint, ControllerTarget,
    DEFAULT_PRESET, DRUM_PADS, DRUM_RACK_BANK, DrumPad, DrumRackState, FlamDirection,
    InstrumentCategory, InstrumentPreset, MidiClip, MidiEffect, MidiEffectKind, MidiNote,
    MusicalTime, PPQ, PRESETS, PitchClass, Project, ProjectSnapshot, QuantizePart,
    QuantizeSettings, RandomizeOptions, RoundRobinMode, SAMPLER_BANK, SampleRef, SamplerSlice,
    SamplerState, SamplerZone, ScaleDefinition, ScaleMode, StrumDirection, Tempo, TimeSignature,
    Track, TrackEffectRef, TrackEffectSlot, TrackKind, load_project_bytes, resolve_preset,
};
use daw_core::{ArrangementLoop, AutomationLane, AutomationSegment, AutomationTarget};
use daw_core::{AutomationPoint, thinned_envelope_points};
use daw_core::{ClipGroove, GroovePlan, GrooveSettings, GrooveTemplate, PitchGrooves};
use daw_core::{FollowAction, FollowAfter, FollowStep, LaunchMode, LaunchQuantize, RepeatRate};
use daw_core::{MULTISAMPLER_BANK, MultiSamplerState};
use daw_engine::analysis::{AnalysisReader, Pitch};
use daw_engine::dither::DitherMode;
use daw_engine::engine::{CountIn, EngineTelemetry};
use daw_engine::live_plugin::{
    LIVE_BLOCK, LIVE_MIDI_COUNT_BYTES, LIVE_MIDI_EVENT_BYTES, LIVE_MIDI_PACKET_BYTES,
    LiveMidiMessage, LivePluginEffect, PluginTiming, live_plugin_pair, validate_worker_ready_magic,
    validate_worker_ready_version,
};
use daw_engine::media::{AssetId, MediaMemory, StreamedAsset};
use daw_engine::midi_capture::{CapturePosition, CaptureTarget, CapturedMidi, MidiCaptureHistory};
use daw_engine::multisample::{
    LoadProgress, MultiSampleSet, MultiSamplerHandle, MultiSamplerInstrument, MultiSamplerShared,
    load_multisample,
};
use daw_engine::plugin_editor::{
    EditorFailure, EditorState, MAX_TITLE_BYTES, OPCODE_COMMAND, OPCODE_CONTROL, OPCODE_SIDECHAIN,
    STATUS_AUDIO_SUBSTITUTED, STATUS_CONTROL, STATUS_NOTICES, notice, read_notices,
};
use daw_engine::session::SessionEnvelope;
use daw_engine::session::{SessionLaunch, TrackLaunch};
use daw_engine::session::{SessionMixerTrace, SessionMixerTransition};
use daw_engine::session::{
    SessionReplayCue, SessionTraceReader, SessionTransition, SessionTransitionKind,
};
use daw_engine::track_capture::{TrackCapture, TrackCaptureStatus};
use daw_engine::{
    ArrangementSchedule, ArrangementSequencer, AudioDriver, DriverConfig, DrumRackHandle,
    DrumRackInstrument, DrumRackShared, EngineCommand, GraphBuilder, LNF1_INSTRUMENT_BANK,
    Lnf1Instrument, Lnf1Page, Lnf1ParamHandle, Lnf1ParamStore, NodeSpec, SamplerHandle,
    SamplerInstrument, SamplerShared, SoundFontBank, SoundFontHandle, SoundFontInstrument,
    SoundFontTone, Source, StereoFrame, build_synth_with_tone, decode_to_source,
    driver::Backend,
    effects::EffectRack,
    live_plugin::LivePluginControl,
    load_sound_font,
    media::{AudioAsset, FinalizedRecording, MediaLoader, MediaTransport, Peak},
    monitor::RecordingMonitor,
};
use daw_engine::{AutomationCurve, AutomationParam};
use daw_engine::{LiveMidiSender, TimedLiveMidi, live_clock_ns};
use daw_engine::{NativeKind as BuiltinKind, NativeParamStore};
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use midir::{MidiInputConnection, MidiOutputConnection};
use pulseaudio::protocol::{self as pulse, stream::StreamFlags};
use rubato::Resampler as _;
use std::hash::{Hash, Hasher};
use std::io::ErrorKind;
use std::io::Write;
use std::io::{self, Read};
use std::io::{BufReader as ExportReader, BufWriter as ExportWriter};
use std::io::{Seek, SeekFrom};
use std::num::NonZeroU64;
use std::os::fd::AsRawFd;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixStream};
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::mpsc as autosave_mpsc;
use std::sync::mpsc;
use std::sync::mpsc as export_mpsc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;

#[path = "ember_grid.rs"]
mod ember_grid;
use ember_grid::*;

#[path = "theme.rs"]
mod theme;
use theme::*;

#[path = "studio_track_management.rs"]
mod studio_track_management;
use studio_track_management::*;

#[path = "studio_clip_management.rs"]
mod studio_clip_management;
use studio_clip_management::*;

#[path = "studio_clip_tools.rs"]
mod studio_clip_tools;
use studio_clip_tools::*;

#[path = "studio_history.rs"]
mod studio_history;
use studio_history::*;

#[path = "studio_live_edit.rs"]
mod studio_live_edit;
use studio_live_edit::*;

#[path = "studio_live_params.rs"]
mod studio_live_params;
use studio_live_params::*;

#[path = "studio_device_racks.rs"]
mod studio_device_racks;
use studio_device_racks::*;

#[path = "studio_rack_editor.rs"]
mod studio_rack_editor;
use studio_rack_editor::*;

#[path = "studio_rack_plugins.rs"]
mod studio_rack_plugins;
use studio_rack_plugins::*;

#[cfg(test)]
#[path = "studio_test_cpu.rs"]
mod test_cpu;

#[cfg(test)]
#[path = "studio_durability_tests.rs"]
mod durability_tests;

#[cfg(test)]
#[path = "studio_backup_tests.rs"]
mod backup_tests;

#[cfg(test)]
#[path = "studio_first_song_tests.rs"]
mod first_song_tests;

#[path = "studio_audio_health.rs"]
mod studio_audio_health;
use studio_audio_health::*;

#[path = "studio_persistence.rs"]
mod studio_persistence;
use studio_persistence::*;

#[path = "studio_missing_media.rs"]
mod studio_missing_media;
use studio_missing_media::*;

#[path = "studio_file_windows.rs"]
mod studio_file_windows;
use studio_file_windows::*;

#[path = "studio_views.rs"]
mod studio_views;
use studio_views::*;

#[path = "studio_oled.rs"]
mod studio_oled;
use studio_oled::*;

#[path = "studio_browser.rs"]
mod studio_browser;
use studio_browser::*;

#[path = "studio_library_index.rs"]
mod studio_library_index;
use studio_library_index::*;

#[path = "studio_piano.rs"]
mod studio_piano;
use studio_piano::*;

#[path = "studio_piano_tools.rs"]
mod studio_piano_tools;
use studio_piano_tools::*;

#[path = "studio_midi_lanes.rs"]
mod studio_midi_lanes;
use studio_midi_lanes::*;

#[path = "studio_midi_files.rs"]
mod studio_midi_files;
use studio_midi_files::*;

#[path = "studio_session.rs"]
mod studio_session;

#[path = "studio_session_recording.rs"]
mod studio_session_recording;
use studio_session_recording::*;

#[path = "studio_session_performance.rs"]
mod studio_session_performance;
use studio_session_performance::*;

#[path = "studio_session_mix.rs"]
mod studio_session_mix;
use studio_session_mix::*;

#[path = "studio_hover_help.rs"]
mod studio_hover_help;
use studio_hover_help::*;

#[path = "studio_recording.rs"]
mod studio_recording;
pub(crate) use studio_recording::*;

#[path = "studio_input_calibration.rs"]
mod studio_input_calibration;
use studio_input_calibration::*;

#[path = "studio_record_timing.rs"]
mod studio_record_timing;
use studio_record_timing::*;

#[path = "studio_midi_input.rs"]
mod studio_midi_input;
use studio_midi_input::*;

#[path = "studio_external_clock.rs"]
mod studio_external_clock;
use studio_external_clock::*;

#[path = "studio_midi_recording.rs"]
mod studio_midi_recording;
use studio_midi_recording::*;

#[path = "studio_midi_map.rs"]
mod studio_midi_map;
use studio_midi_map::*;

#[path = "studio_midi_capture.rs"]
mod studio_midi_capture;

#[path = "studio_devices.rs"]
mod studio_devices;
use studio_devices::*;

#[path = "studio_dynamics.rs"]
mod studio_dynamics;
use studio_dynamics::*;

#[path = "studio_spatial_devices.rs"]
mod studio_spatial_devices;
use studio_spatial_devices::*;

#[path = "studio_presets.rs"]
mod studio_presets;
use studio_presets::*;

#[path = "studio_midi_fx_editor.rs"]
mod studio_midi_fx_editor;
use studio_midi_fx_editor::*;

#[path = "studio_midi_fx_preview.rs"]
mod studio_midi_fx_preview;
use studio_midi_fx_preview::*;

#[path = "studio_beat_fx.rs"]
mod studio_beat_fx;
use studio_beat_fx::*;

#[path = "studio_audio_editor.rs"]
mod studio_audio_editor;

#[path = "studio_warp_markers.rs"]
mod studio_warp_markers;
use studio_warp_markers::*;

#[path = "studio_plugin_discovery.rs"]
mod studio_plugin_discovery;
use studio_plugin_discovery::*;

#[path = "studio_plugin_manager.rs"]
mod studio_plugin_manager;
use studio_plugin_manager::*;
#[path = "studio_plugin_limits.rs"]
mod studio_plugin_limits;
use studio_plugin_limits::*;

#[path = "studio_plugin_render.rs"]
mod studio_plugin_render;

#[path = "studio_plugin_hand_set.rs"]
mod studio_plugin_hand_set;
use studio_plugin_hand_set::*;

#[path = "studio_plugin_start.rs"]
mod studio_plugin_start;
use studio_plugin_start::{
    PluginStarts, StartRequest, capture_insert, capture_track, plugin_identity,
};

#[path = "studio_play_decode.rs"]
mod studio_play_decode;
use studio_play_decode::{LOADING, PlayDecode};

#[path = "studio_live_plugins.rs"]
mod studio_live_plugins;
pub(crate) use studio_live_plugins::*;

#[path = "studio_export.rs"]
mod studio_export;
use studio_export::*;

#[path = "studio_track_print.rs"]
mod studio_track_print;
use studio_track_print::*;

#[path = "studio_export_dialog.rs"]
mod studio_export_dialog;
use studio_export_dialog::*;

#[path = "studio_export_formats.rs"]
mod studio_export_formats;
use studio_export_formats::*;

#[path = "studio_export_lame.rs"]
mod studio_export_lame;
use studio_export_lame::*;

#[path = "studio_instruments.rs"]
mod studio_instruments;
pub(crate) use studio_instruments::*;

#[path = "studio_lnf1.rs"]
mod studio_lnf1;

#[path = "studio_instrument_sources.rs"]
mod studio_instrument_sources;
use studio_instrument_sources::*;

#[path = "studio_native_devices.rs"]
mod studio_native_devices;
use studio_native_devices::*;

#[path = "studio_drum_rack.rs"]
mod studio_drum_rack;
use studio_drum_rack::*;

#[path = "studio_sampler.rs"]
mod studio_sampler;
use studio_sampler::*;

#[path = "studio_output.rs"]
mod studio_output;
use studio_output::*;

#[path = "studio_meters.rs"]
mod studio_meters;
use studio_meters::*;

#[path = "studio_automation.rs"]
mod studio_automation;
use studio_automation::*;

#[path = "studio_clip_envelopes.rs"]
mod studio_clip_envelopes;

#[path = "studio_automation_gestures.rs"]
mod studio_automation_gestures;
use studio_automation_gestures::*;

#[path = "studio_plugin_params.rs"]
mod studio_plugin_params;
#[cfg(test)]
use studio_plugin_params::*;

#[path = "studio_plugin_editors.rs"]
mod studio_plugin_editors;
use studio_plugin_editors::*;

#[path = "studio_editing.rs"]
mod studio_editing;
use studio_editing::*;

#[path = "studio_library_dnd.rs"]
mod studio_library_dnd;
use studio_library_dnd::*;

#[path = "studio_sidechain.rs"]
mod studio_sidechain;
use studio_sidechain::*;

#[path = "studio_boot.rs"]
mod studio_boot;
pub(crate) use studio_boot::*;

#[path = "studio_groove.rs"]
mod studio_groove;
use studio_groove::*;

#[path = "studio_factory.rs"]
mod studio_factory;
use studio_factory::*;

#[cfg(test)]
#[path = "studio_track_node_tests.rs"]
mod studio_track_node_tests;

#[path = "studio_input_picker.rs"]
mod studio_input_picker;
use studio_input_picker::*;

#[path = "studio_input_monitor.rs"]
mod studio_input_monitor;
use studio_input_monitor::*;

#[path = "studio_loss_notice.rs"]
mod studio_loss_notice;
use studio_loss_notice::*;

#[path = "studio_hardware_output.rs"]
mod studio_hardware_output;
use studio_hardware_output::*;

#[path = "studio_plugins_menu.rs"]
mod studio_plugins_menu;
use studio_plugins_menu::*;

#[path = "studio_channel.rs"]
mod studio_channel;
use studio_channel::*;

#[cfg(test)]
#[path = "studio_stress_tests.rs"]
mod studio_stress_tests;

#[path = "studio_channel_clipboard.rs"]
mod studio_channel_clipboard;
use studio_channel_clipboard::*;

#[path = "studio_settings.rs"]
mod studio_settings;
use studio_settings::*;

#[path = "studio_media.rs"]
mod studio_media;
use studio_media::*;

#[cfg(test)]
#[path = "studio_media_tests.rs"]
mod media_budget_tests;

#[path = "studio_tap_tempo.rs"]
mod studio_tap_tempo;
use studio_tap_tempo::*;

#[path = "studio_beats.rs"]
mod studio_beats;
use studio_beats::*;

#[path = "studio_steps.rs"]
mod studio_steps;
use studio_steps::*;

#[path = "studio_sends.rs"]
mod studio_sends;
use studio_sends::*;

#[path = "studio_mastering.rs"]
mod studio_mastering;
use studio_mastering::*;

#[path = "studio_take_lanes.rs"]
mod studio_take_lanes;
use studio_take_lanes::*;

#[cfg(test)]
#[path = "studio_streaming_tests.rs"]
mod arrangement_streaming_tests;

#[path = "studio_transport_layout.rs"]
mod studio_transport_layout;
use studio_transport_layout::*;

#[cfg(test)]
#[path = "studio_transport_tests.rs"]
mod transport_layout_tests;

#[path = "studio_markers.rs"]
mod studio_markers;
use studio_markers::*;

#[cfg(test)]
#[path = "studio_marker_tests.rs"]
mod marker_strip_tests;

#[path = "studio_midi_lane_clips.rs"]
mod studio_midi_lane_clips;
use studio_midi_lane_clips::*;

#[cfg(test)]
#[path = "studio_midi_lane_clip_tests.rs"]
mod midi_lane_clip_tests;

#[path = "studio_effect_faces.rs"]
mod studio_effect_faces;
use studio_effect_faces::*;

const MASTER_ID: u32 = 900_000;
const METRONOME_ID: u32 = 990_000;
const AUDIO_OFFSET: u32 = 10_000;
const MIDI_OFFSET: u32 = 500_000;
const GROUP_OFFSET: u32 = 930_000;
const LIVE_BUS_OFFSET: u32 = 850_000;
/// Internal owner key for master-channel live parameter banks.
const MASTER_CHANNEL_KEY: u64 = u64::MAX;
/// Arrangement clips per project; Session clips have their own sanity bound.
const MAX_CLIPS: usize = daw_core::session::MAX_ARRANGEMENT_CLIPS;
const MAX_TRACKS: usize = daw_core::session::MAX_TRACKS;
const MAX_SESSION_SLOTS: usize = daw_core::session::MAX_SESSION_SLOTS;
/// One live-input monitor node per audio track (armed or not; gain gates it).
const MONITOR_OFFSET: u32 = 870_000;
/// One Session lane node per MIDI track (beside its monitor node).
const SESSION_MIDI_OFFSET: u32 = 2_000_000;
const TRACK_TAP_OFFSET: u32 = 1_000_000;
type PluginScanResult = Result<Vec<PluginClass>, PluginScanFailure>;
type MidiSnapshotState = (u16, u8, u8);
type MidiSnapshotKey = (u32, Arc<str>, u8);
type MidiSnapshotSeed = (Arc<str>, u8, MidiSnapshotState);

#[cfg(test)]
thread_local! {
    /// Monitor target gains computed for the live graph, for observing failed
    /// automatic-arm rollback without a physical audio sink.
    pub(crate) static TEST_MONITOR_GAINS: RefCell<Vec<(u64, f32)>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone)]
struct PreparedAudio {
    asset: Arc<AudioAsset>,
    peaks: Arc<[f32]>,
    peak_windows: RefCell<Vec<CachedPeaks>>,
    // Overlapping Session graphs retain the same PCM identity. Keeping only
    // a weak handle also lets Arrangement release the full resident copy.
    resident_pcm: RefCell<Option<Weak<[StereoFrame]>>>,
}

impl PreparedAudio {
    fn frames(&self) -> u64 {
        self.asset.frame_count()
    }

    /// Build the control-thread media wrapper from an already loaded asset.
    /// Recording finalizers call this off the UI thread after hashing and
    /// decoding complete; moving the prepared value back is generation-checked.
    fn from_asset(asset: Arc<AudioAsset>) -> Self {
        let peaks = match asset.as_ref() {
            AudioAsset::Resident(asset) => {
                let step = (asset.frames.len() / 1200).max(1);
                asset
                    .frames
                    .chunks(step)
                    .map(|block| {
                        block.iter().fold(0.0_f32, |peak, frame| {
                            peak.max(frame.left.abs()).max(frame.right.abs())
                        })
                    })
                    .collect()
            }
            AudioAsset::Streamed(_) => Arc::from([]),
        };
        Self {
            asset,
            peaks,
            peak_windows: RefCell::default(),
            resident_pcm: RefCell::default(),
        }
    }

    /// Resident-only editing consumers can read from the validated asset
    /// without pinning a full copy in the Arrangement cache.
    fn resident_frames(&self) -> Result<Arc<[StereoFrame]>, String> {
        match self.asset.as_ref() {
            AudioAsset::Resident(asset) => Ok(Arc::clone(&asset.frames)),
            AudioAsset::Streamed(asset) => {
                if let Some(frames) = self.resident_pcm.borrow().as_ref().and_then(Weak::upgrade) {
                    return Ok(frames);
                }
                let frames = asset
                    .read_resident_frames()
                    .map_err(|error| error.to_string())?;
                self.resident_pcm.replace(Some(Arc::downgrade(&frames)));
                Ok(frames)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Arrangement,
    Session,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PluginGraphMode {
    Disabled,
    Realtime,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detail {
    Clip,
    DrumSequencer,
    /// Everything on the selected track's channel, in signal order: the
    /// instrument (or input), then each effect and plug-in insert.
    Channel,
    Mixer,
}

/// What File → New Project (or the demo entry) installs once unsaved work
/// is protected.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NewProjectTarget {
    Blank,
    Demo,
    Template(TemplateEntry),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowserSection {
    Factory,
    All,
    Instruments,
    Effects,
    Mixing,
    Mastering,
    MidiFx,
    Plugins,
    Presets,
    Samples,
    Places,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PianoGrid {
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
}
impl PianoGrid {
    /// The legacy value for a division, when the old four-value list has one.
    fn from_division(division: EditDivision) -> Option<Self> {
        match division {
            EditDivision::Quarter => Some(Self::Quarter),
            EditDivision::Eighth => Some(Self::Eighth),
            EditDivision::Sixteenth => Some(Self::Sixteenth),
            EditDivision::ThirtySecond => Some(Self::ThirtySecond),
            _ => None,
        }
    }
    fn ticks(self) -> i64 {
        match self {
            Self::Quarter => EditDivision::Quarter.ticks(),
            Self::Eighth => EditDivision::Eighth.ticks(),
            Self::Sixteenth => EditDivision::Sixteenth.ticks(),
            Self::ThirtySecond => EditDivision::ThirtySecond.ticks(),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Quarter => EditDivision::Quarter.label(),
            Self::Eighth => EditDivision::Eighth.label(),
            Self::Sixteenth => EditDivision::Sixteenth.label(),
            Self::ThirtySecond => EditDivision::ThirtySecond.label(),
        }
    }
}

/// Run `command` and collect its stdout, killing it if it has not exited
/// within `limit`. Returns `None` when it cannot start or times out.
fn command_output_within(command: &mut Command, limit: Duration) -> Option<std::process::Output> {
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Bar length in musical ticks for any numerator/denominator. 6/8 is three
/// quarter notes, not six, so rulers and snap helpers share this one rule.
fn bar_ticks_for(signature: TimeSignature) -> i64 {
    let denominator = i64::from(signature.denominator).max(1);
    i64::from(signature.numerator).saturating_mul(PPQ * 4) / denominator
}

#[derive(Clone, Copy, Debug)]
struct PendingEmptyLaneSeek {
    frame: u64,
    deadline: f64,
    track: u64,
    position: Pos2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeferredPublicationRefresh {
    Monitor,
    FullRestart,
}

/// A committed publication still needs its live playback graph refreshed.
/// This is tracked independently from any queued recording intent.
#[derive(Clone, Default)]
struct PendingPublicationRefresh {
    warning: Option<String>,
    preserve_error: Option<String>,
    preserve_status: Option<String>,
}

/// Bounded failure state for background publication preparation. A failed
/// refresh is never retried by the poll loop alone; an explicit operator
/// action or a relevant settings change releases it.
#[derive(Clone)]
struct PublicationFailure {
    message: String,
    expected_budget_mb: usize,
    expected_streaming: bool,
    expected_sample_rate: u32,
}

pub struct Studio {
    project: Project,
    history: ProjectHistory,
    /// History revision last written to an autosave.
    autosaved_revision: u64,
    /// A save running on a background thread.
    save_job: Option<SaveJob>,
    file_window: Option<OpenFileWindow>,
    /// Counts project replacements.
    project_generation: u64,
    /// The interrupted session that a recovered copy was just saved from.
    session_saved_as: Option<PathBuf>,
    /// Set when the open file came from a newer Rusty: Save refuses to
    /// overwrite it (Save As still works).
    read_only: Option<String>,
    /// Autosaves offered by File → Recover, newest first.
    recover_list: Option<Vec<AutosaveEntry>>,
    last_autosave: Instant,
    autosave_job: Option<AutosaveJob>,
    /// View → History panel open.
    history_panel_open: bool,
    /// App state root (~/.local/share/rustie). None in unit tests so they
    /// never read or write the real user profile.
    state_root: Option<PathBuf>,
    /// User template folder. None in unit tests.
    templates_root: Option<PathBuf>,
    /// Known templates, refreshed when a dialog or Settings needs them.
    templates: Vec<TemplateEntry>,
    /// How many times the template folder was scanned (tests assert it).
    template_scans: usize,
    /// Instance folders whose removal waits for a running save to finish.
    deferred_instance_cleanup: Vec<PathBuf>,
    /// Stale session locks found at startup, with their best autosave.
    pending_sessions: Vec<StaleSession>,
    show_sessions: bool,
    /// Session lock this session owns, so a clean exit can remove it.
    current_lock_dir: Option<PathBuf>,
    /// File → Save as Template / New from Template dialog.
    template_ui: Option<TemplateUi>,
    /// Media copies made when a template was instantiated. A collected save
    /// folds them into the new project folder.
    template_instance: Option<PathBuf>,
    /// New Project target waiting on the save / discard / cancel prompt.
    new_project_prompt: Option<NewProjectTarget>,
    /// New Project that starts only after an in-flight save succeeds.
    pending_after_save: Option<NewProjectTarget>,
    media: HashMap<PathBuf, PreparedAudio>,
    media_loader: MediaLoader,
    media_transport: Option<(u32, Arc<MediaTransport>)>,
    /// Bounds active preparation and retirement ownership for this Studio.
    media_ownership: Arc<MediaOwnershipBudget>,
    /// Retirements that could not be dispatched because the executor queue
    /// was full. They retain their ownership permit until dispatched.
    deferred_retirements: Vec<RetirementJob>,
    publication_rebuild_job: Option<PublicationRebuildJob>,
    publication_rebuild_needed: bool,
    deferred_publication_refresh: Option<DeferredPublicationRefresh>,
    publication_refresh_pending: Option<PendingPublicationRefresh>,
    prepared_live_media_override: Option<PreparedLiveMedia>,
    publication_failure: Option<PublicationFailure>,
    publication_opening_rate: Option<u32>,
    publication_opening_aborted: Option<u32>,
    pending_queued_resume: Option<QueuedRecordIntent>,
    /// Explicit toolbar Return destination (frame, transport revision) kept
    /// across a deferred restart so advancing telemetry cannot replace it.
    explicit_restart_destination: Option<(u64, u64)>,
    /// Authoritative saved-map restart coordinate supplied by a publication
    /// job, bound to its source clock/map. start_playback_inner resolves it
    /// once for the destination clock without re-translating a followed map.
    pre_resolved_restart_origin: Option<RestartOrigin>,
    /// Clock-bound origin of a restart that has not been admitted yet. It
    /// survives deferred admission and converts when the output rate changes.
    pending_restart_origin: Option<RestartOrigin>,
    /// Tempo map the running renderer actually plays. A project edit while a
    /// replacement is deferred does not change what the stream is rendering.
    rendered_tempo_map: Option<daw_core::TempoMap>,
    /// Renderer stop acknowledgement in flight for a FullRestart handover.
    pending_driver_handover: Option<PendingDriverHandover>,
    /// Monotonic ticket for checked renderer stop acknowledgements.
    handover_ticket: u32,
    /// Increments whenever a playback transport instance is created or
    /// replaced. Publication jobs bound to an older instance are obsolete.
    playback_instance: u64,
    /// Increments whenever the effective output clock/configuration changes,
    /// invalidating queued recording intents prepared for the old clock.
    audio_reconfig_generation: u64,
    /// Monotonic revision of recording-plan inputs (count-in, punch, loop).
    recording_plan_revision: u64,
    /// Decoded media at the previous sample rate, kept so switching back
    /// (44.1 <-> 48 kHz) does not decode and resample everything again.
    media_other_rate: Option<(u32, HashMap<PathBuf, PreparedAudio>)>,
    /// Files that failed to decode on open. Their references stay untouched
    /// until the user relinks a checksum-verified candidate or skips them.
    missing_media: Vec<crate::project_media::MissingMedia>,
    show_missing_media: bool,
    /// A recursive search for one missing file, on a worker thread.
    media_search_job: Option<MediaSearchJob>,
    /// Verified candidates offered after a search (missing path, candidate).
    media_search_results: Vec<(PathBuf, PathBuf)>,
    driver: Option<AudioDriver>,
    parked_driver: Option<ParkedDriver>,
    /// Master output meters (left / right), fed by the engine's per-channel
    /// block peaks.
    master_meter_left: EgMeter,
    master_meter_right: EgMeter,
    /// Per-track meters fed by engine node peaks.
    track_meters: HashMap<u64, EgMeter>,
    /// Per-track RMS meters fed by the engine's node RMS.
    track_rms_meters: HashMap<u64, EgMeter>,
    /// Tracks whose meter has latched a clip since the LED was clicked.
    track_clips: HashSet<u64>,
    /// Show each mixer strip's input/inserts/output/sends sections.
    mixer_sections_open: bool,
    /// Master output has latched a clip (sample or true peak at 0 dBFS).
    master_clip: bool,
    /// Latest live master loudness and true peak from the engine.
    master_loudness: daw_engine::MasterLoudness,
    meters_need_repaint: bool,
    /// Newest master scope samples read from the engine ring (reused).
    scope_buffer: Vec<f32>,
    /// `scope_buffer` resampled to the scope's width (reused).
    scope_samples: Vec<f32>,
    output_warm_attempted: bool,
    backend: Backend,
    #[cfg(feature = "native-pipewire")]
    pipewire: daw_engine::driver_pipewire::PipeWireConfig,
    /// Output buffer size in frames (Audio / MIDI devices).
    buffer_frames: u32,
    audio_health: AudioHealthState,
    /// App preferences and the SETTINGS window (studio_settings.rs).
    settings: AppSettings,
    show_devices: bool,
    plugin_windows: PluginWindows,
    plugin_manager: PluginManager,
    device_tab: DeviceTab,
    capture_devices: Option<(Instant, Result<Vec<CaptureSource>, String>)>,
    /// Background PulseAudio input discovery; the UI thread never blocks on it.
    capture_refresh: Option<Receiver<Result<Vec<CaptureSource>, String>>>,
    /// Open capture streams: every armed audio track, plus the selected one
    /// for its input meter. Each feeds that track's monitor ring.
    input_probes: HashMap<u64, InputProbe>,
    session_input_channels: HashMap<u64, InputChannelMap>,
    /// Device and label each armed AUTO track was following when armed.
    auto_inputs: HashMap<u64, (cpal::DeviceId, String)>,
    /// Live returns the user turned on this session; never saved.
    input_monitors: InputMonitors,
    /// An Add Audio still waiting for discovery or for the user's input choice.
    pending_audio_add: Option<PendingAudioAdd>,
    hardware_outputs: HardwareOutputRouting,
    fx_rebuild_pending: bool,
    schedule_refresh_pending: bool,
    spatial_ui: SpatialUi,
    /// The MASTER strip is selected (its chain shows in the CHANNEL tab).
    /// Holds the track selection at that moment: selecting any track
    /// (a different one, or the same one again) hands the focus back.
    master_focus: Option<Option<u64>>,
    /// Routes of the playing graph that mixer controls move live (sends and
    /// the direct-to-master paths a soloed return cuts), with the gain last
    /// sent, so knob moves send only what changed (studio_sends.rs).
    live_routes: Vec<LiveRoute>,
    live_pad_routes: Vec<LivePadRoute>,
    offline_routes: Vec<LiveRoute>,
    /// Live knob values of every built-in effect, keyed by track and effect
    /// uid, shared with the DSP units of the playing graph
    /// (studio_live_params.rs). A knob writes here; it never recompiles.
    effect_params: HashMap<(u64, u64), Arc<daw_engine::EffectParams>>,
    /// Audio graphs compiled so far (live-edit tests and measurements).
    graph_compiles: u64,
    /// Why an insert has no worker, by track and insert uid.
    live_plugin_errors: HashMap<(u64, u64), String>,
    /// Running live worker registries by adoption key. An edit whose insert
    /// identity is unchanged re-registers the same entry, and the engine
    /// moves the running effect into the new graph at the live swap, so the
    /// worker process and bridge survive the edit.
    live_plugin_runtimes: HashMap<u64, LivePluginRuntime>,
    /// Which adoption key serves an insert, in the chain or in a rack, by
    /// track and insert uid. Read it through `running_insert`: it describes
    /// the last compile, not the project. The audio callback never touches it.
    live_plugin_controls: HashMap<(u64, u64), u64>,
    /// Adoption keys whose live swap was sent but not yet confirmed. Once
    /// the swap lands, an entry whose bridge died respawns on the next
    /// rebuild instead of leaving the insert dry.
    pending_live_adoptions: Vec<u64>,
    /// Adoption keys planned by the compile in flight; committed to
    /// `pending_live_adoptions` only when the live swap is accepted.
    planned_live_adoptions: Vec<u64>,
    /// Plug-in workers started ahead of a compile.
    plugin_starts: PluginStarts,
    hover_help: HoverHelp,
    oled: OledState,
    top_bar_left_end: f32,
    top_bar_scope_rect: Rect,
    /// Where the top bar's L/R output meter was drawn (Rect::NOTHING if hidden).
    top_bar_meter_rect: Rect,
    recorder: Option<ActiveRecording>,
    /// Live-input ring per audio track. The graph keeps a monitor node for
    /// every audio track reading its ring, so arming is a gain ramp, never a
    /// graph rebuild or a transport restart.
    track_monitors: HashMap<u64, Arc<RecordingMonitor>>,
    midi_connections: BTreeMap<String, MidiInputConnection<()>>,
    midi_receivers: Vec<(String, Receiver<RoutedMidi>)>,
    clock_receivers: BTreeMap<String, Receiver<(daw_engine::midi_clock::ClockMessage, u64)>>,
    clock_flags: BTreeMap<String, Arc<AtomicBool>>,
    clock_follow: daw_engine::midi_clock::ClockFollower,
    clock_input_bpm: Option<f64>,
    clock_transport_running: bool,
    next_external_tick: Option<i64>,
    last_external_pulse: Option<(u64, Option<i64>)>,
    external_clock: ExternalClock,
    /// Hardware MIDI outputs for external instruments, keyed by port name.
    midi_outputs: BTreeMap<String, MidiOutputConnection>,
    midi_clock_offsets: BTreeMap<String, i32>,
    midi_clock_outputs: BTreeMap<String, crate::midi_clock_out::ClockPort>,
    /// External notes by (input port, input channel, note), so a release
    /// reaches the output that received the note even after a route or track
    /// change. The value is (output port, output channel).
    midi_external_held: HashMap<(Arc<str>, u8, u8), (String, u8)>,
    /// Per-port Track/Remote/Sync flags from Settings > DEVICES.
    midi_ports: BTreeMap<String, MidiPortSetting>,
    /// Last message seen per port, for the activity line.
    midi_port_last: BTreeMap<String, (Instant, String)>,
    /// The last connect error per port, kept until it reconnects.
    midi_port_errors: BTreeMap<String, String>,
    /// Per-port per-channel destination table read by the input thread.
    midi_port_targets: BTreeMap<String, PortTargets>,
    /// Per-port Track flag shared with its router.
    midi_port_track_flags: BTreeMap<String, Arc<AtomicBool>>,
    /// Last hotplug scan; ports are rescanned once a second.
    midi_last_scan: Option<Instant>,
    /// The MIDI mappings window (Ctrl+M).
    midi_mappings_panel: bool,
    /// A target waiting for the next hardware control.
    midi_learn: Option<MidiLearnArm>,
    /// A captured control that collides with an existing mapping; waits for
    /// an explicit replace / add alongside / cancel choice.
    midi_learn_conflict: Option<MidiLearnConflict>,
    /// Description of the most recently captured control, shown in the
    /// mappings panel as confirmation of source and destination.
    midi_learn_confirmed: Option<String>,
    /// Pickup/button state per mapping ((global, index)).
    midi_mapping_states: HashMap<(bool, usize), MidiMappingState>,
    /// App-level transport mappings, shared by every project.
    midi_global_mappings: Vec<MidiMapping>,
    /// Computer keyboard as a MIDI port (K): the A-K row plays notes, Z/X
    /// shifts the octave and C/V sets velocity.
    computer_keyboard: bool,
    /// Key -> (note, velocity, node that received the note-on).
    computer_keyboard_held: HashMap<egui::Key, (u8, u8, u32)>,
    /// Key for each semitone of one octave, C at index 0. Remappable for
    /// non-US layouts; persisted with the rest of the computer keyboard.
    computer_key_map: [egui::Key; 13],
    /// The semitone waiting for a new key in Settings, if any.
    computer_key_remap: Option<usize>,
    computer_velocity: u8,
    /// Target node and engine sender shared with the MIDI input thread.
    midi_live: LiveMidiShared,
    midi_held: HashMap<(Arc<str>, u8, u8), u32>,
    midi_sustain_node: HashMap<(Arc<str>, u8), u32>,
    midi_pending_panics: std::collections::BTreeSet<u32>,
    /// Recovery tickets queued for pending panic destinations, retained until
    /// the callback acknowledges application.
    midi_panics_sent: BTreeMap<u32, u64>,
    /// Barrier generation that could not yet be admitted to the engine's
    /// recovery ring and must be republished before panics.
    midi_pending_barrier: Option<u64>,
    /// Ordered-notice sequence superseded by the latest routing reset. Notices
    /// extracted before a clock-driven stop must not be applied afterwards.
    midi_notice_floor: u64,
    /// External output ports whose emergency silence failed and must retry.
    midi_pending_output_panics: std::collections::BTreeSet<String>,
    midi_output_panic_retry_at: Option<Instant>,
    midi_overflow: Arc<std::sync::atomic::AtomicBool>,
    midi_take: Option<MidiTake>,
    /// Opt-in lower-zone MPE capture for this app session.
    midi_mpe_recording: bool,
    midi_mpe_pitch: [u16; 16],
    midi_mpe_pressure: [u8; 16],
    midi_mpe_timbre: [u8; 16],
    /// Route node and input port most recently seen by the UI mirror.
    midi_mpe_route: Option<(u32, Arc<str>)>,
    /// Complete pre-record expression snapshots by destination route, input
    /// port and source channel. Multiple ports can hold state at once.
    midi_mpe_snapshots: HashMap<MidiSnapshotKey, MidiSnapshotState>,
    pending_midi_expression: Vec<PendingMidiExpression>,
    /// Selected live-MIDI target node last advertised by sync_live_midi.
    midi_routed_node: Option<u32>,
    midi_overdub: bool,
    /// Built-in SoundFont instrument rack state.
    soundfont_banks: Vec<PathBuf>,
    soundfonts: HashMap<String, SoundFontBank>,
    soundfont_loads: HashMap<String, std::sync::mpsc::Receiver<Result<SoundFontBank, String>>>,
    soundfont_handles: HashMap<u32, SoundFontHandle>,
    soundfont_error: Option<String>,
    soundfont_rebuild_pending: bool,
    soundfont_ready: bool,
    keyboard_octave: i8,
    instrument_tones: HashMap<u64, SoundFontTone>,
    /// Lock-free UI-to-audio parameter bridges keyed by track ID.
    lnf1_handles: HashMap<InstrumentKey, Lnf1ParamHandle>,
    lnf1_page: Lnf1Page,
    /// Parameter stores and panel state of PNO-1 / EPN-1 / SYN-1 / FM-1, by track.
    native_handles: HashMap<InstrumentKey, daw_engine::NativeParamHandle>,
    native_panels: HashMap<u64, NativePanelState>,
    /// DRUM RACK / SAMPLER sample buffers and their lock-free handles.
    native_samples: NativeSampleCache,
    /// Factory library browser, audition and credits (studio_factory.rs).
    factory: FactoryUi,
    /// Loaded MULTI-SAMPLER instruments, by SFZ reference.
    multi_samples: MultiSampleCache,
    multi_handles: HashMap<InstrumentKey, MultiSamplerHandle>,
    drum_rack_handles: HashMap<InstrumentKey, DrumRackHandle>,
    sampler_handles: HashMap<InstrumentKey, SamplerHandle>,
    drum_ui: DrumRackUi,
    /// Step sequencer view state (studio_steps.rs).
    step_ui: StepUi,
    sampler_ui: SamplerUi,
    keyboard_mouse_note: Option<(u32, u8)>,
    keyboard_held: HashMap<egui::Key, (u32, u8)>,
    sample_rate: u32,
    playhead_frame: u64,
    seek_preview_frame: Option<u64>,
    arrangement_seek_revision: u64,
    /// Increments only for explicit user transport moves (seek/Return), not
    /// natural playback advancement. Queued recording compares this context.
    transport_context_revision: u64,
    /// Increments when the recording context changes (view or a competing
    /// capture start). Queued recording intents bind to this generation.
    recording_context_generation: u64,
    pending_arrangement_seek: Option<u64>,
    /// A MIDI lane click waits for egui's double-click window before sending
    /// its single-click seek. A second click creates a clip without transport
    /// side effects.
    pending_empty_lane_seek: Option<PendingEmptyLaneSeek>,
    /// A live graph swap was sent and not yet adopted; the playhead display
    /// rebases at its swap point once it is.
    live_swap_pending: bool,
    arrangement_plain_press: bool,
    playing: bool,
    watchdog_last_callbacks: u64,
    watchdog_last_change: Instant,
    selected_track: Option<u64>,
    selected_clip: Option<u64>,
    arrangement_selection: Vec<u64>,
    next_id: u64,
    view: View,
    detail: Detail,
    track_rename: Option<(u64, String)>,
    /// Arrangement marker being renamed: (marker id, draft name).
    marker_rename: Option<(u64, String)>,
    /// Mutable time range selected on the ruler, in ticks. Insert/delete time
    /// act on it; the loop bracket is separate.
    time_selection: Option<(i64, i64)>,
    /// Scroll the Arrangement horizontally to keep the playhead visible.
    follow_playhead: bool,
    /// Last rendered horizontal viewport of the Arrangement lane content:
    /// (scroll offset, visible width). The overview strip reads it next frame.
    arrangement_viewport: Option<(f32, f32)>,
    /// Incoming clip whose crossfade handle is being dragged.
    crossfade_drag: Option<u64>,
    track_delete: Option<u64>,
    clip_delete: Option<(u64, u64)>,
    /// The open "Slice to Drum Rack" window, if any.
    slice_dialog: Option<SliceDialog>,
    fold: bool,
    scale_highlight: bool,
    scale_lock: bool,
    piano_grid: PianoGrid,
    /// Piano editing division and its mode and snap toggle (session-local).
    piano_edit_division: EditDivision,
    piano_grid_mode: EditorGridMode,
    piano_snap: bool,
    piano_note_length: PianoGrid,
    piano_selected: Option<PianoNoteId>,
    piano_scroll_clip: Option<BTreeSet<u64>>,
    piano_note_drag: Option<PianoNoteDrag>,
    piano_selection: BTreeSet<PianoNoteId>,
    piano_selection_clips: BTreeSet<u64>,
    piano_rubber: Option<Pos2>,
    /// Retained note-area bounds and the paste line, on the roll's shared
    /// time axis. UI state; never saved with the project.
    piano_span: Option<PianoSpan>,
    piano_phrase: Option<PianoPhrase>,
    piano_insertion: Option<i64>,
    /// Text the OS clipboard receives after a note or clip copy, so hosts that only
    /// forward Ctrl+V when the clipboard is non-empty still emit Paste.
    editor_clipboard_text: Option<String>,
    piano_keyboard_focus: bool,
    /// Last editing owner was the MIDI note editor, not an Arrangement clip.
    /// Persists across menu pointer presses and is restored with history.
    piano_note_owned: bool,
    piano_quantize: PianoQuantizePrefs,
    piano_tool_dialog: Option<(u64, PianoToolDialog)>,
    piano_stamp: Option<PianoStamp>,
    piano_note_names: bool,
    piano_velocity_colors: bool,
    piano_show_ghosts: bool,
    piano_ghost_tracks: Option<BTreeSet<u64>>,
    piano_lane: PianoLane,
    piano_lane_height: f32,
    piano_lane_draw: bool,
    piano_lane_gesture: Option<(u64, LaneGesture)>,
    piano_cc_custom: u8,
    piano_vel_set: u8,
    piano_vel_random: (u8, u8),
    piano_vel_seed: u64,
    browser_section: BrowserSection,
    browser_ready: bool,
    browser_width: f32,
    /// The Library row selected by a single click. UI-only state: selecting
    /// never mutates the project; dropping the row does.
    library_selected: Option<String>,
    library: LibraryState,
    /// Bottom editor height chosen by dragging its grip.
    detail_height: f32,
    midi_fx_editor: MidiFxEditor,
    sample_roots: Vec<PathBuf>,
    sample_paths: Vec<PathBuf>,
    /// .mid / .midi files found in the Library folders.
    midi_paths: Vec<PathBuf>,
    plugin_paths: Vec<PathBuf>,
    /// Canonical identity per discovered bundle, resolved once per scan so
    /// library filtering never touches the filesystem.
    plugin_identities: HashMap<PathBuf, PathBuf>,
    boot_plugin_catalog: Option<BootCatalogJob>,
    boot_soundfont_catalog: Option<BootCatalogJob>,
    plugin_selected: Option<PathBuf>,
    plugin_classes: Vec<PluginClass>,
    selected_class_id: Option<String>,
    plugin_scan_job: Option<(PathBuf, mpsc::Receiver<PluginScanResult>)>,
    plugin_scan_error: Option<String>,
    plugin_job: Option<std::sync::mpsc::Receiver<Result<PathBuf, String>>>,
    track_print_job: Option<TrackPrintJob>,
    export_dialog: Option<ExportOptions>,
    export_summary: Option<Vec<(String, ExportMeasurement)>>,
    export_job: Option<ArrangementExportJob>,
    session_active: HashMap<u64, u64>,
    /// Focused Session cell `(track id, scene id)` for keyboard launching.
    session_slot: Option<(u64, u64)>,
    session_record_bars: Option<u8>,
    show_clip_envelopes: bool,
    session_record_target: Option<SessionRecordTarget>,
    session_record_ticket: u32,
    session_mixer_pending: bool,
    session_uncompiled_clips: HashSet<u64>,
    /// Track whose Gate-mode clip is playing while its launch key is held.
    session_gate: Option<u64>,
    /// Scene playing by launch and the frame it started, for scene follow.
    session_scene: Option<(u64, u64)>,
    playback_view: View,
    session_trace_readers: Vec<(u64, SessionTraceReader)>,
    session_mix_reader: Option<SessionMixerTrace>,
    session_performance: Option<SessionPerformanceCapture>,
    pending_performance_scene: Option<PendingPerformanceScene>,
    live_meter_pending: bool,
    session_meters: HashMap<u64, Arc<daw_engine::session::SlotMeter>>,
    project_path: Option<PathBuf>,
    search: String,
    error: Option<String>,
    status: String,
    zoom: f32,
    snap: bool,
    /// Arrangement grid spacing used by snapping and keyboard moves.
    grid: ArrangeGrid,
    /// Fixed or Adaptive Arrangement grid (saved as `arrange-grid-mode`).
    arrange_grid_mode: EditorGridMode,
    /// Tracks selected by modifier clicks or a rubber band, besides
    /// `selected_track` (the focused one).
    selected_tracks: Vec<u64>,
    /// Piano roll pixels per beat and audio editor magnification.
    piano_zoom: f32,
    audio_zoom: f32,
    /// Zoom waiting for its editor to apply it, plus scroll offsets that
    /// keep the zoom anchored on the next frame.
    zoom_request: Option<ZoomRequest>,
    pending_arrange_scroll: Option<f32>,
    pending_piano_scroll: Option<f32>,
    pending_audio_scroll: Option<f32>,
    /// Loop tempo of prepared sources, analysed off the UI thread.
    tempo_analyses: TempoAnalyses,
    /// File whose detected tempo is announced once its analysis finishes.
    import_tempo_notice: Option<PathBuf>,
    /// Warp marker selected in the audio editor: clip id and source frame.
    warp_marker_selected: Option<(u64, u64)>,
    /// Warp marker drag in progress; the project changes on release.
    warp_marker_drag: Option<WarpMarkerDrag>,
    /// Bottom editor area, so keyboard zoom can tell which editor is meant.
    detail_rect: Rect,
    /// Track move or rubber band in progress on the Arrangement.
    arrange_gesture: Option<ArrangeGesture>,
    folded_arrangement_groups: HashSet<u64>,
    clip_drag_preview: Option<(u64, f32)>,
    clip_drag_origin_x: Option<f32>,
    /// Snap parameters frozen when the current clip move or trim started.
    clip_gesture_snap: Option<EditGestureSnap<ArrangeGrid>>,
    /// A wheel or key zoom that arrived during a timing drag, applied after it.
    queued_arrange_zoom: Option<(f32, f32)>,
    queued_piano_zoom: Option<(f32, f32)>,
    /// Loop or punch bracket drag in progress (frozen snap, original brackets).
    ruler_gesture: Option<RulerGesture>,
    clip_resize_drag: Option<ClipTrimEdge>,
    clip_resize_preview: Option<(u64, f32)>,
    clip_clipboard: Vec<(u64, Clip)>,
    /// A copied channel (track). Paste always makes a new channel.
    channel_clipboard: Option<ChannelClipboard>,
    /// Whether Ctrl+C / Ctrl+V / Ctrl+D act on clips or on the channel.
    edit_focus: EditFocus,
    /// Arrangement notes and automation the engine's sequencer plays now.
    schedule: ArrangementSchedule,
    /// Build counter for sequencers sent to the engine (newest wins there).
    sequencer_revision: u64,
    #[cfg(test)]
    precision_graph_builds: usize,
    /// Where the engine's unwrapped timeline was last rebased (play, seek,
    /// live swap) and the loop bracket in force then, to fold the timeline
    /// back into project frames for the playhead.
    play_project_start: u64,
    display_loop: Option<(u64, u64)>,
    /// Loop bracket drag on the ruler: (anchor beat, current beat).
    loop_drag: Option<LoopDrag>,
    punch_drag: Option<LoopDrag>,
    /// Automation breakpoint being dragged: (track, lane, point index).
    automation_drag: Option<(u64, usize, usize)>,
    /// Global automation ARM (190): armed and playing, knob moves write into
    /// their lanes. Session state; the project schema is untouched.
    automation_armed: bool,
    /// TOUCH or LATCH (Settings > Arrangement).
    automation_record_mode: AutomationRecordMode,
    /// The open touch/latch write, if any.
    automation_gesture: Option<AutomationGesture>,
    /// Lanes bypassed by a manual touch while disarmed, awaiting RE-ENABLE.
    automation_reenable: BTreeSet<(u64, AutomationTarget)>,
    /// Selected automation points: (track, lane, point index).
    automation_selected: Vec<(u64, usize, usize)>,
    /// Copied automation points, anchored to their earliest tick.
    automation_clipboard: Option<AutomationClipboard>,
    /// Plug-in parameter cards (studio_plugin_params.rs): each device's own
    /// search by (track id, insert uid), whether an idle engine may start to
    /// load a card's parameters (the app does; headless tests do not), and
    /// the inserts already tried. Session state, never saved.
    param_search: HashMap<(u64, u64), studio_plugin_params::ParamSearch>,
    /// "AUTOMATED" key of the parameter cards: list only automated ones.
    param_automated_only: bool,
    plugin_autoload: bool,
    plugin_autoload_tried: HashSet<(u64, usize)>,
    /// Plug-in editor windows wanted open (studio_plugin_editors.rs); app
    /// session only, never saved.
    plugin_editors: HashMap<(u64, u64), EditorWish>,
    last_plugin_touch: HashMap<u64, (u64, u64, u32)>,
    /// TAP key burst (studio_tap_tempo.rs).
    tap: TapTempo,
    /// Device presets, A/B comparison and the preset save dialog
    /// (studio_presets.rs). The comparison slots are session state.
    presets: PresetUi,
    /// Mastering recipe control surface, preview dialog and master chain
    /// variations (studio_mastering.rs). Never saved with the project.
    mastering: MasteringUi,
    dirty: bool,
}

/// Tonality limit for Texture clips (Hz). Starting value; needs listening tests.
const TEXTURE_TONALITY_HZ: f32 = 1500.0;

/// Warp parameters for a saved stretch: the stretch ratio is the source
/// frames consumed per timeline frame, and the warp's own pitch and cents
/// shift the output. The seed is the clip id, so a saved clip always renders
/// the same way.
fn warp_params(
    clip_id: u64,
    warp: &daw_core::WarpSettings,
    project_bpm: f64,
) -> daw_engine::WarpParams {
    daw_engine::WarpParams {
        speed: if warp.follow_tempo {
            warp.source_bpm
                .map_or(1.0, |source_bpm| project_bpm / source_bpm)
        } else {
            warp.stretch_ratio.unwrap_or(1.0)
        },
        semitones: warp.pitch_semitones.clamp(-24.0, 24.0)
            + warp.fine_cents.clamp(-50.0, 50.0) / 100.0,
        accurate_pitch: warp.engine_rev == 2,
        seed: clip_id as u32,
        // Texture keeps only the content below this limit in tune; Tonal shifts all.
        // Starting value, not yet tuned by ear (see the PR's open items).
        tonality_hz: if warp.mode == daw_core::WarpMode::Texture {
            TEXTURE_TONALITY_HZ
        } else {
            0.0
        },
    }
}

fn resolved_warp_map(
    warp: &daw_core::WarpSettings,
    source_offset_frames: u64,
    duration_ticks: i64,
    sample_rate: u32,
) -> Result<Option<daw_core::WarpMap>, String> {
    if let Some(map) = warp.map.as_ref() {
        return Ok(Some(map.clone()));
    }
    let Some(source_bpm) = warp
        .follow_tempo
        .then_some(warp.source_bpm)
        .flatten()
        .filter(|bpm| bpm.is_finite() && *bpm > 0.0)
    else {
        return Ok(None);
    };
    if sample_rate == 0 || duration_ticks <= 0 {
        return Err("follow-tempo map needs a positive rate and duration".to_owned());
    }
    let source_advance =
        f64::from(sample_rate) * 60.0 * duration_ticks as f64 / (daw_core::PPQ as f64 * source_bpm);
    if !source_advance.is_finite() || source_advance < 1.0 {
        return Err("follow-tempo source duration is outside the supported range".to_owned());
    }
    let source_end = source_offset_frames
        .checked_add(source_advance.round() as u64)
        .ok_or_else(|| "follow-tempo source endpoint overflows".to_owned())?;
    Ok(Some(daw_core::WarpMap {
        sample_rate,
        anchors: vec![
            daw_core::WarpAnchor {
                source_frame: source_offset_frames,
                tick: 0,
            },
            daw_core::WarpAnchor {
                source_frame: source_end,
                tick: duration_ticks,
            },
        ],
    }))
}

fn compile_warp_map(
    warp: &daw_core::WarpSettings,
    clip: &Clip,
    placement: daw_engine::LaneClipPlacement,
    source_frames: u64,
    project: &Project,
    output_rate: u32,
) -> Result<Option<Arc<daw_engine::WarpPlaybackMap>>, String> {
    compile_warp_map_in_tempo(
        warp,
        clip,
        placement,
        source_frames,
        &project.tempo_map,
        output_rate,
    )
}

fn compile_warp_map_in_tempo(
    warp: &daw_core::WarpSettings,
    clip: &Clip,
    placement: daw_engine::LaneClipPlacement,
    source_frames: u64,
    tempo_map: &daw_core::TempoMap,
    output_rate: u32,
) -> Result<Option<Arc<daw_engine::WarpPlaybackMap>>, String> {
    let Some(map) = resolved_warp_map(
        warp,
        placement.source_offset_frames,
        clip.duration.ticks(),
        output_rate,
    )?
    else {
        return Ok(None);
    };
    if output_rate == 0 || map.sample_rate == 0 {
        return Err("warp map rates must be positive".to_owned());
    }
    let offset_at_map_rate = match &clip.kind {
        ClipKind::Audio(audio) => audio.source_offset_frames,
        ClipKind::Midi(_) => return Err("warp maps require audio clips".into()),
    };
    let end = map
        .anchors
        .last()
        .map(|anchor| anchor.source_frame)
        .unwrap_or(0);
    map.validate(offset_at_map_rate, end, clip.duration.ticks())
        .map_err(str::to_owned)?;
    let source_end_at_output_rate = u64::try_from(
        (u128::from(end) * u128::from(output_rate) + u128::from(map.sample_rate / 2))
            / u128::from(map.sample_rate),
    )
    .map_err(|_| "warp map source endpoint overflows".to_owned())?;
    if source_end_at_output_rate > source_frames {
        return Err("warp map endpoint exceeds decoded source media".to_owned());
    }
    let timeline = daw_core::time::TempoTimeline::new(tempo_map, output_rate)
        .map_err(|error| error.to_string())?;
    let length = placement.end_frame.saturating_sub(placement.start_frame);
    let mut tick_at_output = BTreeMap::<u64, f64>::new();
    tick_at_output.insert(0, 0.0);
    tick_at_output.insert(length, clip.duration.ticks() as f64);
    let clip_start_tick = clip.start.ticks();
    let musical_start_frame = timeline.frame_at_tick(clip_start_tick);
    let clip_end_tick = clip_start_tick
        .checked_add(clip.duration.ticks())
        .ok_or_else(|| "warp clip end tick overflows".to_owned())?;
    let mut authored = Vec::new();
    for anchor in &map.anchors {
        let tick = clip
            .start
            .ticks()
            .checked_add(anchor.tick)
            .ok_or_else(|| "warp map timeline tick overflows".to_owned())?;
        let frame = timeline.frame_at_tick(tick);
        let output_frame = frame
            .checked_sub(musical_start_frame)
            .ok_or_else(|| "warp map begins before clip placement".to_owned())?;
        if warp.map.is_some() {
            authored.push(output_frame);
        }
        tick_at_output.insert(output_frame, anchor.tick as f64);
    }
    let changes = tempo_map.changes().collect::<Vec<_>>();
    for (index, (at, _)) in changes.iter().enumerate() {
        let tick = at.ticks();
        if tick > clip_start_tick && tick < clip_end_tick {
            let frame = timeline.frame_at_tick(tick);
            if let Some(relative) = frame
                .checked_sub(musical_start_frame)
                .filter(|frame| *frame < length)
            {
                tick_at_output.entry(relative).or_insert_with(|| {
                    timeline.position_at_frame(frame as f64).0 - clip_start_tick as f64
                });
            }
        }
        if tempo_map.is_ramp_start(*at)
            && let Some((ramp_end, _)) = changes.get(index + 1)
        {
            let ramp_start_tick = tick.max(clip_start_tick);
            let ramp_end_tick = ramp_end.ticks().min(clip_end_tick);
            if ramp_start_tick < ramp_end_tick {
                let ramp_start_frame = timeline.frame_at_tick(ramp_start_tick);
                let ramp_end_frame = timeline.frame_at_tick(ramp_end_tick);
                let mut frame = ramp_start_frame.saturating_add(daw_engine::WARP_QUANTUM as u64);
                while frame < ramp_end_frame {
                    if let Some(relative) = frame
                        .checked_sub(musical_start_frame)
                        .filter(|r| *r < length)
                    {
                        let local_tick =
                            timeline.position_at_frame(frame as f64).0 - clip_start_tick as f64;
                        tick_at_output.entry(relative).or_insert(local_tick);
                    }
                    frame = frame.saturating_add(daw_engine::WARP_QUANTUM as u64);
                }
            }
        }
    }
    let points = tick_at_output
        .into_iter()
        .map(|(output_frame, tick)| {
            let source = map
                .source_at_tick(tick, output_rate)
                .ok_or_else(|| "warp map does not cover the compiled tempo schedule".to_owned())?;
            if !source.is_finite() || source < 0.0 || source > u64::MAX as f64 {
                return Err("warp map produced an invalid source frame".to_owned());
            }
            Ok(daw_engine::WarpMapPoint {
                output_frame,
                source_frame: source.round() as u64,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let result = daw_engine::WarpPlaybackMap::new(points)
        .and_then(|map| map.with_authored_anchors(&authored))
        .map_err(|error| error.to_string())?;
    if result.end_frame() != length {
        return Err("warp map endpoint does not match rendered clip duration".to_owned());
    }
    Ok(Some(Arc::new(result)))
}

impl Studio {
    /// Read the actual default output sink's sample rate, not an unrelated
    /// microphone's rate or the daemon's generic default specification.
    /// PulseAudio can silently stop callback delivery at a mismatched rate.
    /// Parsing is isolated for deterministic tests without hardware.
    fn default_sink_rate(info: &str, sinks: &str) -> Option<u32> {
        let default_name = info
            .lines()
            .find_map(|line| line.trim().strip_prefix("Default Sink: "))?
            .trim();
        sinks.lines().find_map(|line| {
            let fields = line.split('\t').collect::<Vec<_>>();
            if fields.get(1).map(|name| name.trim()) != Some(default_name) {
                return None;
            }
            let rate = fields
                .get(3)?
                .split_whitespace()
                .last()?
                .trim_end_matches("Hz")
                .parse::<u32>()
                .ok()?;
            [44_100, 48_000, 96_000].contains(&rate).then_some(rate)
        })
    }

    pub(crate) fn negotiate_sample_rate() -> u32 {
        if let Ok(forced) = std::env::var("RUSTIE_SAMPLE_RATE")
            && let Ok(rate) = forced.parse::<u32>()
            && [44_100, 48_000, 96_000].contains(&rate)
        {
            return rate;
        }
        // A wedged sound server must not stall startup or the stall watchdog.
        let limit = Duration::from_secs(2);
        let (Some(info), Some(sinks)) = (
            command_output_within(Command::new("pactl").arg("info"), limit),
            command_output_within(
                Command::new("pactl").args(["list", "short", "sinks"]),
                limit,
            ),
        ) else {
            return 48_000;
        };
        if !info.status.success() || !sinks.status.success() {
            return 48_000;
        }
        Self::default_sink_rate(
            &String::from_utf8_lossy(&info.stdout),
            &String::from_utf8_lossy(&sinks.stdout),
        )
        .unwrap_or(48_000)
    }

    fn opening_time_signature(&self) -> TimeSignature {
        daw_core::meter::meter_at(&self.project.meter_changes, self.project.time_signature, 0)
    }

    fn bar_ticks(&self) -> i64 {
        bar_ticks_for(self.opening_time_signature())
    }

    /// Playhead shown to the user: the engine's generated frame minus the
    /// output stream's predicted callback-to-playback delay. Clamped at zero.
    fn displayed_playhead_frame(generated: u64, delay_us: u64, rate: u32) -> u64 {
        generated.saturating_sub(delay_us.saturating_mul(u64::from(rate)) / 1_000_000)
    }

    fn playhead_step_tick(&self, direction: i64, by_beat: bool) -> i64 {
        let current = self.tick_at_frame(self.playhead_frame);
        let changes = &self.project.meter_changes;
        if changes.is_empty() {
            let bar = self.bar_ticks();
            let step = if by_beat { (bar / 4).max(1) } else { bar };
            return current.saturating_add(direction * step).max(0);
        }
        let initial_meter = self.project.time_signature;
        let query = if direction < 0 {
            current.saturating_sub(1).max(0)
        } else {
            current
        };
        let (left, right) = if by_beat {
            let (bar, offset) =
                daw_core::meter::bar_and_offset_of_tick(changes, initial_meter, query);
            let meter = daw_core::meter::meter_at(changes, initial_meter, bar);
            let step = 4 * PPQ / i64::from(meter.denominator.max(1));
            let left = query - offset % step;
            (left, left.saturating_add(step))
        } else {
            arrangement_grid_bounds(initial_meter, changes, ArrangeGrid::Bar, query)
        };
        if direction < 0 { left } else { right }
    }

    fn seek_to_frame(&mut self, frame: u64) {
        self.pending_empty_lane_seek = None;
        if self.transport_take_active() {
            self.error = Some(
                "stop the current take before seeking: moving the transport while armed would misalign the recording."
                    .into(),
            );
            return;
        }
        self.seek_preview_frame = None;
        // A worker owns the old origin after admission. An empty-lane
        // click may also have cleared it before the click deadline. Either
        // way a newer seek needs its own clock until the restart completes.
        let restart_outstanding = self.pending_restart_origin.is_some()
            || self.pending_driver_handover.is_some()
            || self.deferred_publication_refresh == Some(DeferredPublicationRefresh::FullRestart)
            || self
                .publication_rebuild_job
                .as_ref()
                .is_some_and(|job| matches!(job.purpose, PublicationRebuildPurpose::FullRestart));
        let seek_origin = restart_outstanding.then(|| {
            RestartOrigin::new(
                self.recording_cursor_on_saved_map(frame),
                self.sample_rate,
                &self.project.tempo_map,
            )
        });
        let queued_canceled = self.note_explicit_transport_change();
        if self.playing
            && self.playback_view == View::Arrangement
            && let Some(driver) = self.driver.as_mut()
        {
            let revision = self.arrangement_seek_revision.wrapping_add(1);
            if driver
                .controller()
                .seek_arrangement(frame, revision)
                .is_err()
            {
                self.error =
                    Some("audio command queue is full; seek was not applied. try again.".into());
                return;
            }
            self.pending_restart_origin = seek_origin;
            self.arrangement_seek_revision = revision;
            self.pending_arrangement_seek = Some(frame);
            self.playhead_frame = frame;
            // The engine's sequencer chases at the seek point by itself.
            self.rebase_display(frame);
        } else {
            self.playhead_frame = frame;
            self.pending_restart_origin = seek_origin;
            // A draining take has already handed its writers to the
            // background finalizer; update the cursor without rebuilding the
            // output/monitor stream on the UI thread.
            if !self.recorder_is_finalizing() {
                self.restart_for_edit();
            }
        }
        self.oled.reset_motion();
        self.status = if queued_canceled {
            format!("seek: {} • queued recording canceled", self.time_display())
        } else {
            format!("seek: {}", self.time_display())
        };
    }

    /// The engine rebased its timeline at `frame` (play, seek, live swap).
    fn rebase_display(&mut self, frame: u64) {
        self.play_project_start = frame;
        self.display_loop = self.playback_loop_frames();
    }

    /// Project frame of the engine's unwrapped timeline frame, repeating the
    /// loop bracket the way the engine wraps: only when playback started
    /// before the loop's end.
    fn fold_timeline(timeline: u64, play_start: u64, loop_range: Option<(u64, u64)>) -> u64 {
        match loop_range {
            Some((start, end)) if end > start && play_start < end && timeline >= end => {
                start + (timeline - end) % (end - start)
            }
            _ => timeline,
        }
    }

    /// Wrap `schedule` in a sequencer for the engine, newer than any sent.
    fn arrangement_sequencer(&mut self, schedule: &ArrangementSchedule) -> ArrangementSequencer {
        self.sequencer_revision += 1;
        ArrangementSequencer::new(schedule).with_revision(self.sequencer_revision)
    }

    /// Synchronous construction for tests. The app itself starts through
    /// the loading window (`RustyApp`, studio_boot.rs).
    #[cfg(test)]
    pub fn new(cc: &eframe::CreationContext<'_>, initial_project_path: Option<PathBuf>) -> Self {
        install_midnight_ember_theme(&cc.egui_ctx);
        // Ctrl+= / Ctrl+- zoom the timeline and editors, not the whole UI.
        cc.egui_ctx
            .options_mut(|options| options.zoom_with_keyboard = false);
        let mut studio = Self::with_sample_rate(Self::negotiate_sample_rate());
        studio.discover_soundfonts();
        if let Some(path) = initial_project_path {
            studio.load_project_path(path);
        }
        studio
    }

    /// Studio for the loading window: theme and fonts only. Sample rate,
    /// audio, library, SoundFonts and the project arrive from boot workers.
    fn new_deferred(cc: &eframe::CreationContext<'_>) -> Self {
        install_midnight_ember_theme(&cc.egui_ctx);
        cc.egui_ctx
            .options_mut(|options| options.zoom_with_keyboard = false);
        // An ordinary launch starts on an empty project. A deliberately
        // selected default template is applied at handoff, and the demo song
        // only opens through its explicit menu entry or --demo.
        let mut studio = Self::with_project(48_000, Self::empty_project());
        studio.plugin_autoload = true;
        studio
    }

    /// Populated fixture for tests that exercise editing on real clips. The
    /// app itself starts empty through `new_deferred`.
    #[cfg(test)]
    fn with_sample_rate(sample_rate: u32) -> Self {
        Self::with_project(sample_rate, Self::demo_project())
    }

    /// The ordinary empty project: no tracks, clips or notes. The Master
    /// channel belongs to the model, so it is always available.
    fn empty_project() -> Project {
        let mut project = Project::new("Untitled", Tempo::default());
        project.global_scale = Some(ScaleDefinition::new(PitchClass::C, ScaleMode::Major));
        project.session = None;
        project.prepare_session().expect("valid empty Session");
        project
    }

    /// The built-in example song. Only an explicit choice (the demo menu
    /// entry, --demo, or a test exercising populated editing) builds it.
    fn demo_project() -> Project {
        let mut project = Project::new("Demo Song", Tempo::default());
        project.global_scale = Some(ScaleDefinition::new(PitchClass::C, ScaleMode::Major));
        let mut track = Track::new(1, "Demo Sine Synth", TrackKind::Midi);
        let pitches = [60, 64, 67, 72, 67, 64, 62, 60];
        let notes = pitches
            .into_iter()
            .enumerate()
            .map(|(i, pitch)| MidiNote {
                expression: None,
                step: Default::default(),
                pitch,
                start: MusicalTime::from_ticks(i as i64 * PPQ),
                duration: MusicalTime::from_ticks(PPQ * 3 / 4),
                velocity: 100,
                muted: false,
            })
            .collect();
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(notes)),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);

        // A small, genuinely playable three-track starter song. These are
        // live MIDI clips routed to the built-in synth, not decorative UI data.
        let mut bass = Track::new(3, "Sine Bassline", TrackKind::Midi);
        bass.volume = 0.34;
        let bass_notes = [36_u8, 36, 43, 43, 41, 41, 43, 43]
            .into_iter()
            .enumerate()
            .map(|(i, pitch)| MidiNote {
                expression: None,
                step: Default::default(),
                pitch,
                start: MusicalTime::from_ticks(i as i64 * PPQ),
                duration: MusicalTime::from_ticks(PPQ * 7 / 8),
                velocity: 73,
                muted: false,
            })
            .collect();
        bass.clips.push(Clip {
            id: 4,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(bass_notes)),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(bass);

        let mut chords = Track::new(5, "Sine Chords", TrackKind::Midi);
        chords.volume = 0.22;
        let chord_notes = [
            (0_i64, [60_u8, 64, 67]),
            (2_i64, [65_u8, 69, 72]),
            (4_i64, [67_u8, 71, 74]),
            (6_i64, [60_u8, 64, 67]),
        ]
        .into_iter()
        .flat_map(|(beat, pitches)| {
            pitches.into_iter().map(move |pitch| MidiNote {
                expression: None,
                step: Default::default(),
                pitch,
                start: MusicalTime::from_ticks(beat * PPQ),
                duration: MusicalTime::from_ticks(2 * PPQ - PPQ / 8),
                velocity: 55,
                muted: false,
            })
        })
        .collect();
        chords.clips.push(Clip {
            id: 6,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(chord_notes)),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(chords);

        project.session = None;
        project.prepare_session().expect("valid demo Session");
        project
    }

    fn with_project(sample_rate: u32, project: Project) -> Self {
        let settings = AppSettings::load(default_config_dir());
        let grid = load_arrange_grid();
        let arrange_grid_mode = read_pref(settings.config_dir.as_deref(), EditorGridMode::FILE)
            .map_or_else(EditorGridMode::default, |text| EditorGridMode::parse(&text));
        let (duration, step_pref_result) = StepDivision::load(&settings, grid);
        let automation_record_mode = settings.automation_record_mode;
        let piano_quantize = PianoQuantizePrefs::load(settings.config_dir.as_deref());
        let plugin_manager = PluginManager::load(settings.config_dir.as_deref());
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let next_id = project.next_object_id().unwrap();
        let midi_ports = load_midi_ports(settings.config_dir.as_deref());
        let midi_global_mappings = load_global_midi_mappings(settings.config_dir.as_deref());
        let computer_keys = ComputerKeyboardPrefs::load(settings.config_dir.as_deref());
        // An empty project selects nothing; a populated one starts on its
        // first track and clip.
        let selected_track = project.tracks.first().map(|track| track.id);
        let selected_clip = project
            .tracks
            .first()
            .and_then(|track| track.clips.first())
            .map(|clip| clip.id);
        let mut studio = Self {
            history: ProjectHistory::new(&project),
            autosaved_revision: 0,
            save_job: None,
            file_window: None,
            project_generation: 0,
            session_saved_as: None,
            read_only: None,
            recover_list: None,
            last_autosave: Instant::now(),
            autosave_job: None,
            history_panel_open: false,
            state_root: default_state_root(),
            templates_root: default_templates_root(),
            templates: Vec::new(),
            template_scans: 0,
            deferred_instance_cleanup: Vec::new(),
            pending_sessions: Vec::new(),
            show_sessions: false,
            current_lock_dir: None,
            template_ui: None,
            template_instance: None,
            new_project_prompt: None,
            pending_after_save: None,
            project,
            media: HashMap::new(),
            media_loader: Self::new_media_loader(settings.media_streaming),
            media_transport: None,
            media_ownership: MediaOwnershipBudget::new(STUDIO_MEDIA_OWNERSHIP_LIMIT),
            deferred_retirements: Vec::new(),
            publication_rebuild_job: None,
            publication_rebuild_needed: false,
            deferred_publication_refresh: None,
            publication_refresh_pending: None,
            prepared_live_media_override: None,
            publication_failure: None,
            publication_opening_rate: None,
            publication_opening_aborted: None,
            pending_queued_resume: None,
            explicit_restart_destination: None,
            pre_resolved_restart_origin: None,
            pending_restart_origin: None,
            rendered_tempo_map: None,
            pending_driver_handover: None,
            handover_ticket: 0,
            playback_instance: 0,
            audio_reconfig_generation: 0,
            recording_plan_revision: 0,
            media_other_rate: None,
            missing_media: Vec::new(),
            show_missing_media: false,
            media_search_job: None,
            media_search_results: Vec::new(),
            driver: None,
            parked_driver: None,
            master_meter_left: EgMeter::default(),
            master_meter_right: EgMeter::default(),
            track_meters: HashMap::new(),
            track_rms_meters: HashMap::new(),
            track_clips: HashSet::new(),
            mixer_sections_open: true,
            master_clip: false,
            master_loudness: daw_engine::MasterLoudness::default(),
            meters_need_repaint: false,
            scope_buffer: vec![0.0; MASTER_SCOPE_SAMPLES],
            scope_samples: Vec::with_capacity(512),
            output_warm_attempted: false,
            // Desktop PulseAudio usually owns the physical audio interface;
            // direct ALSA often opens a discovered but busy device.
            backend: load_backend(settings.config_dir.as_deref()).unwrap_or(Backend::PulseAudio),
            #[cfg(feature = "native-pipewire")]
            pipewire: daw_engine::driver_pipewire::PipeWireConfig {
                fixed_quantum: saved_buffer_frames(&audio_buffer_path()).is_some() && !cfg!(test),
                ..daw_engine::driver_pipewire::PipeWireConfig::from_environment()
            },
            buffer_frames: if cfg!(test) {
                128
            } else {
                load_buffer_frames(&audio_buffer_path())
            },
            audio_health: AudioHealthState::default(),
            settings,
            show_devices: false,
            plugin_windows: PluginWindows::default(),
            plugin_manager,
            device_tab: DeviceTab::Hardware,
            capture_devices: None,
            capture_refresh: None,
            input_probes: HashMap::new(),
            session_input_channels: HashMap::new(),
            auto_inputs: HashMap::new(),
            pending_audio_add: None,
            input_monitors: InputMonitors::default(),
            hardware_outputs: HardwareOutputRouting::default(),
            fx_rebuild_pending: false,
            schedule_refresh_pending: false,
            spatial_ui: SpatialUi::default(),
            master_focus: None,
            live_routes: Vec::new(),
            live_pad_routes: Vec::new(),
            offline_routes: Vec::new(),
            effect_params: HashMap::new(),
            graph_compiles: 0,
            live_plugin_errors: HashMap::new(),
            live_plugin_runtimes: HashMap::new(),
            live_plugin_controls: HashMap::new(),
            pending_live_adoptions: Vec::new(),
            planned_live_adoptions: Vec::new(),
            plugin_starts: PluginStarts::default(),
            hover_help: HoverHelp::default(),
            oled: OledState::default(),
            top_bar_left_end: 0.0,
            top_bar_scope_rect: Rect::NOTHING,
            top_bar_meter_rect: Rect::NOTHING,
            recorder: None,
            track_monitors: HashMap::new(),
            midi_connections: BTreeMap::new(),
            midi_receivers: Vec::new(),
            clock_receivers: BTreeMap::new(),
            clock_flags: BTreeMap::new(),
            clock_follow: Default::default(),
            clock_input_bpm: None,
            clock_transport_running: false,
            next_external_tick: None,
            last_external_pulse: None,
            external_clock: Default::default(),
            midi_outputs: BTreeMap::new(),
            midi_clock_outputs: BTreeMap::new(),
            midi_clock_offsets: BTreeMap::new(),
            midi_external_held: HashMap::new(),
            midi_ports,
            midi_port_last: BTreeMap::new(),
            midi_port_errors: BTreeMap::new(),
            midi_port_targets: BTreeMap::new(),
            midi_port_track_flags: BTreeMap::new(),
            midi_last_scan: None,
            midi_mappings_panel: false,
            midi_learn: None,
            midi_learn_conflict: None,
            midi_learn_confirmed: None,
            midi_mapping_states: HashMap::new(),
            midi_global_mappings,
            computer_keyboard: computer_keys.enabled,
            computer_keyboard_held: HashMap::new(),
            computer_key_map: computer_keys.layout,
            computer_key_remap: None,
            computer_velocity: computer_keys.velocity,
            midi_live: LiveMidiShared::default(),
            midi_held: HashMap::new(),
            midi_sustain_node: HashMap::new(),
            midi_pending_panics: std::collections::BTreeSet::new(),
            midi_panics_sent: BTreeMap::new(),
            midi_pending_barrier: None,
            midi_notice_floor: 0,
            midi_pending_output_panics: std::collections::BTreeSet::new(),
            midi_output_panic_retry_at: None,
            midi_overflow: Arc::default(),
            midi_take: None,
            midi_mpe_recording: false,
            midi_mpe_pitch: [8192; 16],
            midi_mpe_pressure: [0; 16],
            midi_mpe_timbre: [64; 16],
            midi_mpe_route: None,
            midi_mpe_snapshots: HashMap::new(),
            pending_midi_expression: Vec::new(),
            midi_routed_node: None,
            midi_overdub: false,
            soundfont_banks: Vec::new(),
            soundfonts: HashMap::new(),
            soundfont_loads: HashMap::new(),
            soundfont_handles: HashMap::new(),
            soundfont_error: None,
            soundfont_rebuild_pending: false,
            soundfont_ready: false,
            keyboard_octave: computer_keys.octave,
            instrument_tones: HashMap::new(),
            lnf1_handles: HashMap::new(),
            lnf1_page: Lnf1Page::Tune,
            native_handles: HashMap::new(),
            native_panels: HashMap::new(),
            native_samples: NativeSampleCache::default(),
            factory: FactoryUi::default(),
            multi_samples: MultiSampleCache::default(),
            multi_handles: HashMap::new(),
            drum_rack_handles: HashMap::new(),
            sampler_handles: HashMap::new(),
            drum_ui: DrumRackUi::default(),
            step_ui: StepUi {
                duration,
                ..StepUi::default()
            },
            sampler_ui: SamplerUi::default(),
            keyboard_mouse_note: None,
            keyboard_held: HashMap::new(),
            sample_rate,
            playhead_frame: 0,
            seek_preview_frame: None,
            arrangement_seek_revision: 0,
            transport_context_revision: 0,
            recording_context_generation: 0,
            pending_arrangement_seek: None,
            pending_empty_lane_seek: None,
            live_swap_pending: false,
            arrangement_plain_press: false,
            playing: false,
            watchdog_last_callbacks: 0,
            watchdog_last_change: Instant::now(),
            selected_track,
            selected_clip,
            arrangement_selection: Vec::new(),
            next_id,
            view: if std::env::args().any(|arg| arg == "--session") {
                View::Session
            } else {
                View::Arrangement
            },
            detail: if std::env::args().any(|arg| arg == "--session") {
                Detail::Mixer
            } else {
                Detail::Clip
            },
            track_rename: None,
            marker_rename: None,
            time_selection: None,
            follow_playhead: false,
            arrangement_viewport: None,
            crossfade_drag: None,
            track_delete: None,
            clip_delete: None,
            slice_dialog: None,
            fold: false,
            scale_highlight: true,
            scale_lock: false,
            piano_grid: PianoGrid::Sixteenth,
            piano_edit_division: EditDivision::Sixteenth,
            piano_grid_mode: EditorGridMode::Fixed,
            piano_snap: true,
            piano_note_length: PianoGrid::Quarter,
            piano_selected: None,
            piano_scroll_clip: None,
            piano_note_drag: None,
            piano_selection: BTreeSet::new(),
            piano_selection_clips: BTreeSet::new(),
            piano_rubber: None,
            piano_span: None,
            piano_phrase: None,
            piano_insertion: None,
            editor_clipboard_text: None,
            piano_keyboard_focus: false,
            piano_note_owned: false,
            piano_quantize,
            piano_tool_dialog: None,
            piano_stamp: None,
            piano_note_names: false,
            piano_velocity_colors: false,
            piano_show_ghosts: false,
            piano_ghost_tracks: None,
            piano_lane: PianoLane::Velocity,
            piano_lane_height: LANE_HEIGHT_DEFAULT,
            piano_lane_draw: false,
            piano_lane_gesture: None,
            piano_cc_custom: 74,
            piano_vel_set: 100,
            piano_vel_random: (60, 120),
            piano_vel_seed: 1,
            browser_section: BrowserSection::Instruments,
            browser_ready: false,
            browser_width: 252.0,
            library_selected: None,
            library: LibraryState::default(),
            detail_height: DETAIL_DEFAULT_HEIGHT,
            midi_fx_editor: MidiFxEditor::default(),
            sample_roots: [
                Some(home.join("Music")),
                Some(home.join("Samples")),
                Some(home.join("Downloads")),
                user_library_root(),
            ]
            .into_iter()
            .flatten()
            .collect(),
            sample_paths: Vec::new(),
            midi_paths: Vec::new(),
            plugin_paths: Vec::new(),
            plugin_identities: HashMap::new(),
            boot_plugin_catalog: None,
            boot_soundfont_catalog: None,
            plugin_selected: None,
            plugin_classes: Vec::new(),
            selected_class_id: None,
            plugin_scan_job: None,
            plugin_scan_error: None,
            plugin_job: None,
            track_print_job: None,
            export_dialog: None,
            export_summary: None,
            export_job: None,
            session_active: HashMap::new(),
            session_slot: None,
            session_record_bars: None,
            show_clip_envelopes: false,
            session_record_target: None,
            session_record_ticket: 0,
            session_mixer_pending: false,
            session_uncompiled_clips: HashSet::new(),
            session_gate: None,
            session_scene: None,
            playback_view: View::Arrangement,
            session_trace_readers: Vec::new(),
            session_mix_reader: None,
            session_performance: None,
            pending_performance_scene: None,
            live_meter_pending: false,
            session_meters: HashMap::new(),
            project_path: None,
            search: String::new(),
            error: step_pref_result
                .err()
                .map(|error| format!("could not remember step size: {error}")),
            status: "ready".into(),
            zoom: 56.0,
            snap: true,
            grid,
            arrange_grid_mode,
            selected_tracks: Vec::new(),
            piano_zoom: PIANO_ZOOM_DEFAULT,
            audio_zoom: 1.0,
            zoom_request: None,
            pending_arrange_scroll: None,
            pending_piano_scroll: None,
            pending_audio_scroll: None,
            tempo_analyses: TempoAnalyses::new(),
            import_tempo_notice: None,
            warp_marker_selected: None,
            warp_marker_drag: None,
            detail_rect: Rect::NOTHING,
            arrange_gesture: None,
            folded_arrangement_groups: HashSet::new(),
            clip_drag_preview: None,
            clip_drag_origin_x: None,
            clip_gesture_snap: None,
            queued_arrange_zoom: None,
            queued_piano_zoom: None,
            ruler_gesture: None,
            clip_resize_drag: None,
            clip_resize_preview: None,
            clip_clipboard: Vec::new(),
            channel_clipboard: None,
            edit_focus: EditFocus::Clips,
            schedule: ArrangementSchedule::default(),
            sequencer_revision: 0,
            #[cfg(test)]
            precision_graph_builds: 0,
            display_loop: None,
            play_project_start: 0,
            loop_drag: None,
            punch_drag: None,
            automation_drag: None,
            automation_armed: false,
            automation_record_mode,
            automation_gesture: None,
            automation_reenable: BTreeSet::new(),
            automation_selected: Vec::new(),
            automation_clipboard: None,
            param_search: HashMap::new(),
            param_automated_only: false,
            plugin_autoload: false,
            plugin_autoload_tried: HashSet::new(),
            plugin_editors: HashMap::new(),
            last_plugin_touch: HashMap::new(),
            tap: TapTempo::default(),
            presets: PresetUi::default(),
            mastering: MasteringUi::default(),
            dirty: false,
        };
        // Tests name plug-ins that are not in any plug-in folder; those about
        // permission call this themselves.
        if !cfg!(test) {
            studio.refresh_trusted_plugin_folders();
        }
        if studio.view == View::Session {
            studio.selected_clip = studio
                .project
                .tracks
                .first()
                .and_then(|track| track.session_slots.values().next())
                .map(|clip| clip.id);
            studio.selected_track = studio.project.tracks.first().map(|track| track.id);
        }
        studio
    }

    fn apply_error<T>(&mut self, result: Result<T, String>) -> Option<T> {
        match result {
            Ok(v) => {
                self.error = None;
                Some(v)
            }
            Err(err) => {
                self.status = "operation failed".into();
                self.error = Some(err);
                None
            }
        }
    }

    fn new_media_loader(streaming: bool) -> MediaLoader {
        MediaLoader::for_session(streaming)
            .unwrap_or_else(|_| MediaLoader::new(PathBuf::new(), false))
    }

    /// Classify and prepare one source and its overview off the audio thread.
    fn prepare_audio_file(
        loader: &mut MediaLoader,
        path: &Path,
        sample_rate: u32,
    ) -> Result<PreparedAudio, String> {
        let asset = loader
            .load(path, sample_rate)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Self::prepare_audio_asset(asset))
    }

    fn prepare_audio_asset(asset: Arc<AudioAsset>) -> PreparedAudio {
        PreparedAudio::from_asset(asset)
    }

    fn decode_cached(&mut self, path: &Path) -> Result<(), String> {
        if self
            .media
            .get(path)
            .is_some_and(|media| media.asset.id().sample_rate.get() == self.sample_rate)
        {
            return Ok(());
        }
        let prepared = Self::prepare_audio_file(&mut self.media_loader, path, self.sample_rate)?;
        self.commit_decoded(path, prepared);
        Ok(())
    }

    /// Cache a decoded file, sharing a disk asset another path already uses.
    fn commit_decoded(&mut self, path: &Path, prepared: PreparedAudio) {
        let prepared = self
            .media
            .values()
            .find(|other| {
                other.asset.id() == prepared.asset.id()
                    && matches!(other.asset.as_ref(), AudioAsset::Streamed(_))
            })
            .cloned()
            .unwrap_or(prepared);
        self.commit_prepared_media(path, prepared);
    }

    /// Prepare a freshly finalized take before adding its clip. Reopen the
    /// path even if it already has a cache entry, and verify the writer's
    /// frame count before publishing the replacement asset to the project.
    fn prepare_recorded_take(
        &mut self,
        path: &Path,
        take: FinalizedRecording,
        sample_rate: u32,
    ) -> Result<(), String> {
        let frames = take.frames();
        let asset = self
            .media_loader
            .load_recording(path, sample_rate, take)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let prepared = Self::prepare_audio_asset(asset);
        if prepared.frames() != frames {
            return Err(format!(
                "finalized take has {} frames, expected {frames}: {}",
                prepared.frames(),
                path.display()
            ));
        }
        self.commit_prepared_media(path, prepared);
        Ok(())
    }

    /// Insert an asset prepared off the UI thread after generation and project
    /// checks pass. The path may have held different audio before. A capture-
    /// rate asset is never placed in the active playback-rate map: it is kept
    /// only in the matching alternate-rate cache, or its source file remains
    /// available for active-rate preparation.
    fn commit_prepared_media(&mut self, path: &Path, prepared: PreparedAudio) {
        let rate = prepared.asset.id().sample_rate.get();
        if rate == self.sample_rate {
            if let Some(replaced) = self.media.get(path) {
                self.tempo_analyses.forget(replaced.asset.id());
            }
            self.media.insert(path.to_path_buf(), prepared);
        } else if let Some((cached_rate, media)) = self.media_other_rate.as_mut()
            && *cached_rate == rate
        {
            media.insert(path.to_path_buf(), prepared);
        }
    }

    /// Imports into the selected AUDIO lane, if any. A user-created empty
    /// "Vocals" track should receive the dragged WAV and show its waveform;
    /// silently creating another track is surprising and looks like a failure.
    fn import_audio(&mut self, path: PathBuf) {
        let selected_audio = self.selected_track.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|t| t.id == *id && t.kind == TrackKind::Audio)
        });
        if let Some(track_id) = selected_audio {
            self.session_append_audio(track_id, path.clone());
        } else {
            self.add_audio(path.clone());
        }
        // Measure the tempo in the background and say what was found. The
        // estimate is shown only; the clip and the project stay as imported.
        if self.media.contains_key(&path) {
            self.import_tempo_notice = Some(path);
            self.poll_import_tempo();
        }
    }

    fn add_audio(&mut self, path: PathBuf) {
        if self.visible_clip_count() >= self.visible_clip_limit()
            || self.project.tracks.len() >= MAX_TRACKS
        {
            self.error = Some(format!(
                "limit: at most {} clips and {MAX_TRACKS} tracks",
                self.visible_clip_limit()
            ));
            return;
        }
        let decoded = self.decode_cached(&path);
        if self.apply_error(decoded).is_none() {
            return;
        }
        let Some(cached) = self.media.get(&path) else {
            return;
        };
        let duration_seconds = cached.frames() as f64 / self.sample_rate as f64;
        let ticks = (duration_seconds
            * self
                .project
                .tempo_map
                .tempo_at(MusicalTime::ZERO)
                .map_or(120.0, |t| t.bpm())
            / 60.0
            * PPQ as f64)
            .round()
            .max(1.0) as i64;
        let track_id = self.next_id;
        self.next_id += 1;
        let clip_id = self.next_id;
        self.next_id += 1;
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("audio")
            .to_string();
        let mut track = Track::new(track_id, name, TrackKind::Audio);
        let clip = Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(ticks),
            kind: ClipKind::Audio(AudioClip {
                source: path.clone(),
                warped: false,
                warp: None,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0,
                reversed: false,
                pitch_semitones: 0.0,
                fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        if self.view == View::Session {
            track
                .session_slots
                .insert(self.project.session.as_ref().unwrap().scenes[0], clip);
        } else {
            track.clips.push(clip);
        }

        self.project.tracks.push(track);
        self.selected_track = Some(track_id);
        self.selected_clip = Some(clip_id);
        self.dirty = true;
        self.status = format!("imported {} ({duration_seconds:.1}s)", path.display());
        self.restart_for_edit();
    }

    // Recording targets Arrangement even when the Session grid is visible.
    fn clip_count(&self) -> usize {
        self.project.tracks.iter().map(|t| t.clips.len()).sum()
    }

    /// Clip limit of the current view.
    fn visible_clip_limit(&self) -> usize {
        if self.view == View::Session {
            MAX_SESSION_SLOTS
        } else {
            MAX_CLIPS
        }
    }

    fn visible_clip_count(&self) -> usize {
        self.project
            .tracks
            .iter()
            .map(|t| {
                if self.view == View::Session {
                    t.session_slots.len()
                } else {
                    t.clips.len()
                }
            })
            .sum()
    }

    fn add_audio_track(&mut self) {
        if self.project.tracks.len() >= MAX_TRACKS {
            self.error = Some("maximum 48 tracks and groups".into());
            return;
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.project
            .tracks
            .push(Track::new(id, format!("AUDIO {id}"), TrackKind::Audio));
        self.selected_track = Some(id);
        self.selected_clip = None;
        self.dirty = true;
        self.status = "audio track created • right-click its name to import a clip".into();
        self.restart_for_edit();
    }

    fn add_midi_track(&mut self) {
        self.add_midi_track_with_clip(true);
    }

    fn add_midi_track_from_ui(&mut self) {
        self.add_midi_track_with_clip(self.view == View::Session);
    }

    fn add_midi_track_with_clip(&mut self, seed_clip: bool) {
        if (seed_clip && self.visible_clip_count() >= self.visible_clip_limit())
            || self.project.tracks.len() >= MAX_TRACKS
        {
            self.error = Some(format!(
                "limit: at most {} clips and {MAX_TRACKS} tracks",
                self.visible_clip_limit()
            ));
            return;
        }
        let track_id = self.next_id;
        self.next_id += 1;
        let mut track = Track::new(track_id, format!("MIDI {track_id}"), TrackKind::Midi);
        let selected_clip = if seed_clip {
            let clip_id = self.next_id;
            self.next_id += 1;
            let clip = Clip {
                id: clip_id,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(16 * PPQ),
                kind: ClipKind::Midi(MidiClip::default()),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            };
            if self.view == View::Session {
                track
                    .session_slots
                    .insert(self.project.session.as_ref().unwrap().scenes[0], clip);
            } else {
                track.clips.push(clip);
            }
            Some(clip_id)
        } else {
            None
        };

        self.project.tracks.push(track);
        self.selected_track = Some(track_id);
        self.selected_clip = selected_clip;
        self.dirty = true;
        self.restart_for_edit();
    }

    fn track_midi_node(id: u64) -> Result<u32, String> {
        u32::try_from(id)
            .ok()
            .and_then(|n| n.checked_add(MIDI_OFFSET))
            .filter(|id| *id < MASTER_ID)
            .ok_or("midi track id out of range".into())
    }

    /// The Session lane node of MIDI track `id`: plays every slot clip of
    /// the track, beside the track's live-MIDI monitor node.
    fn session_midi_node(id: u64) -> Result<u32, String> {
        u32::try_from(id)
            .ok()
            .and_then(|n| n.checked_add(SESSION_MIDI_OFFSET))
            .filter(|id| *id < SESSION_MIDI_OFFSET * 2)
            .ok_or("midi track id out of range".into())
    }

    /// One track's Session lane, resuming the clip that is playing now and
    /// publishing every clip's slot meter.
    fn session_lane(
        meters: &mut HashMap<u64, Arc<daw_engine::session::SlotMeter>>,
        active: Option<(u64, u64)>,
        clock: &Arc<daw_engine::session::SessionClock>,
        lane: usize,
        voices: Vec<daw_engine::session::SessionVoice>,
        seed: u64,
    ) -> daw_engine::session::SessionLane {
        let lane = daw_engine::session::SessionLane::new(clock.clone(), lane, voices, active)
            .with_follow_seed(seed);
        meters.extend(lane.meters());
        lane
    }

    /// A slot clip's saved launch behaviour, with its Session row and scene
    /// id, so the lane can walk rows and jump to a scene.
    fn session_launch_of(&self, clip: &Clip, scene: u64) -> (daw_core::ClipLaunch, u32, u64) {
        let session = self.project.session.as_ref();
        let launch = session
            .and_then(|session| session.launch(clip.id))
            .cloned()
            .unwrap_or(daw_core::ClipLaunch {
                clip: clip.id,
                ..daw_core::ClipLaunch::default()
            });
        let row = session.map_or(0, |session| {
            session
                .scenes
                .iter()
                .position(|&id| id == scene)
                .unwrap_or(0)
        });
        (launch, row as u32, scene)
    }

    fn group_node(id: u64) -> Result<u32, String> {
        u32::try_from(id)
            .ok()
            .and_then(|n| n.checked_add(GROUP_OFFSET))
            .ok_or("group id out of range".into())
    }

    /// Returns are buses like groups and share their id range: track ids
    /// are unique, so a return keeps its node (and reverb tail) when returns
    /// are added, removed or reordered.
    fn return_node(id: u64) -> Result<u32, String> {
        Self::group_node(id)
    }

    fn live_audio_bus_node(id: u64) -> Result<u32, String> {
        u32::try_from(id)
            .ok()
            .and_then(|id| id.checked_add(LIVE_BUS_OFFSET))
            .filter(|id| *id < MASTER_ID)
            .ok_or("live clap audio bus id out of range".into())
    }

    fn audio_uses_spatial_insert(effects: &[BuiltinEffect]) -> bool {
        effects.iter().any(Self::is_spatial_insert)
    }

    fn is_spatial_insert(effect: &BuiltinEffect) -> bool {
        effect.enabled
            && (matches!(
                effect.kind,
                BuiltinEffectKind::Convolution
                    | BuiltinEffectKind::PlateHall
                    | BuiltinEffectKind::Spectrum
                    | BuiltinEffectKind::Tuner
            ) || (effect.kind == BuiltinEffectKind::Eq8 && effect.spatial.eq_overlay))
    }

    fn track_uses_spatial_insert(track: &Track) -> bool {
        Self::audio_uses_spatial_insert(&track.effects)
            || track.racks.iter().any(|rack| {
                let mut found = false;
                rack.visit_audio_effects(&mut |effect| found |= Self::is_spatial_insert(effect));
                found
            })
    }

    fn audio_uses_insert_bus(track: &Track) -> bool {
        track.live_inserts.iter().any(|insert| insert.enabled)
            || track.has_interleaved_effects()
            || rack_uses_expanded_graph(track)
            || Self::track_uses_spatial_insert(track)
    }

    fn tap_input_node(id: u64) -> Result<u32, String> {
        u32::try_from(id)
            .ok()
            .and_then(|id| id.checked_add(TRACK_TAP_OFFSET))
            .filter(|&id| id < SESSION_MIDI_OFFSET)
            .ok_or("track tap id out of range".into())
    }

    /// Graph nodes that carry a track's fader gain and pan in the given view.
    fn track_mix_nodes(track: &Track, session: bool) -> Vec<u32> {
        let mut nodes = Vec::new();
        match track.kind {
            TrackKind::Audio
                if (session || track.frozen.is_none()) && Self::audio_uses_insert_bus(track) =>
            {
                nodes.extend(Self::live_audio_bus_node(track.id).ok())
            }
            TrackKind::Audio => nodes.extend(Self::track_audio_node(track.id).ok()),
            TrackKind::Midi => {
                if session && !track.session_slots.is_empty() {
                    nodes.extend(
                        Self::session_midi_node(track.id)
                            .ok()
                            .map(|node| Self::rack_midi_fader_node(track, node)),
                    );
                }
                nodes.extend(
                    Self::track_midi_node(track.id)
                        .ok()
                        .map(|node| Self::rack_midi_fader_node(track, node)),
                );
            }
            _ => {}
        }
        nodes
    }

    /// The Arrangement node that plays every clip of audio track `id`. Track
    /// and clip IDs share one ID space, so this never collides with a clip node.
    fn track_audio_node(id: u64) -> Result<u32, String> {
        Self::clip_audio_node(id)
    }

    fn monitor_node(id: u64) -> Result<u32, String> {
        u32::try_from(id)
            .ok()
            .and_then(|id| id.checked_add(MONITOR_OFFSET))
            .filter(|id| *id < MASTER_ID)
            .ok_or("input monitor id out of range".into())
    }

    /// Fader gain of a monitored, audible audio track's live input; silent
    /// with MON off. Arming never changes it.
    fn monitor_gain(&self, track: &Track) -> f32 {
        if !self.input_monitors.live(track) {
            return 0.0;
        }
        if Self::audio_uses_insert_bus(track) {
            1.0
        } else {
            self.project.source_gain(track)
        }
    }

    fn clip_audio_node(id: u64) -> Result<u32, String> {
        u32::try_from(id)
            .ok()
            .and_then(|n| n.checked_add(AUDIO_OFFSET))
            .filter(|id| *id < MIDI_OFFSET)
            .ok_or("audio clip id out of range".into())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn compiled_graph_with_live(
        &mut self,
        enable_live: bool,
    ) -> Result<daw_engine::AudioGraph, String> {
        self.compiled_graph_with_plugins(
            if enable_live {
                PluginGraphMode::Realtime
            } else {
                PluginGraphMode::Disabled
            },
            false,
        )
    }

    fn compiled_graph(&mut self) -> Result<daw_engine::AudioGraph, String> {
        self.compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
    }

    /// `allow_adoption` plans worker adoption for unchanged inserts; it must
    /// only be set when the compiled graph will be swapped in live, because
    /// adoption moves the running effect at the swap itself.
    fn compiled_graph_with_plugins(
        &mut self,
        plugin_mode: PluginGraphMode,
        allow_adoption: bool,
    ) -> Result<daw_engine::AudioGraph, String> {
        let compiled = self.with_playback_tempo_map(|studio| {
            studio.compiled_export_routing(plugin_mode, allow_adoption, None)
        });
        if plugin_mode == PluginGraphMode::Realtime {
            self.plugin_starts.compiled();
        }
        compiled
    }

    fn compiled_export_routing(
        &mut self,
        plugin_mode: PluginGraphMode,
        allow_adoption: bool,
        export_channel: Option<u64>,
    ) -> Result<daw_engine::AudioGraph, String> {
        #[cfg(test)]
        {
            self.precision_graph_builds += 1;
        }
        self.project.validate_racks().map_err(str::to_owned)?;
        if let Some(track) = self.project.tracks.iter().find(|track| {
            (self.view == View::Session || track.frozen.is_none())
                && !track_rack_graph_supported(track, true)
        }) {
            return Err(format!(
                "The rack on '{}' uses an unsupported device position, flat plug-in or keyed insert.",
                track.name,
            ));
        }
        let enable_live = plugin_mode == PluginGraphMode::Realtime;
        let enable_plugins = plugin_mode != PluginGraphMode::Disabled;
        let adopt = allow_adoption && enable_live;
        let spatial = Self::audio_uses_spatial_insert(&self.project.master.effects)
            || self
                .project
                .tracks
                .iter()
                .any(Self::track_uses_spatial_insert);
        let media = if spatial {
            self.media_retained_bytes()
                .map_err(|error| error.to_string())?
        } else {
            0
        };
        let available = self
            .settings
            .media_budget_bytes()
            .saturating_sub(media)
            .saturating_sub(self.spatial_ui.held_graph_bytes());
        let mut spatial_budget = SpatialBuildBudget::new(available);
        // Offline nodes for a track share a graph-private parameter bank.
        // They must never publish into the live UI/audio handles.
        let mut offline_lnf1_handles = HashMap::new();
        let mut offline_native_handles = HashMap::new();
        let mut offline_drum_handles = HashMap::new();
        let mut offline_sampler_handles = HashMap::new();
        let mut offline_multi_handles = HashMap::new();
        self.graph_compiles += 1;
        // Pasted or hand-built inserts may lack a unique id; live parameters
        // are addressed by it.
        self.project.ensure_effect_uids();
        // Plug-in automation lanes address inserts by uid.
        self.project.ensure_insert_uids();
        self.project.keep_returns_last();
        self.project.validate_input_taps().map_err(str::to_owned)?;
        let session = self.view == View::Session;
        let paths = self
            .project
            .tracks
            .iter()
            .filter(|track| session || track.frozen.is_none())
            .flat_map(|t| t.playback_clips(session))
            .filter_map(|c| match &c.kind {
                ClipKind::Audio(audio) => Some(audio.source.clone()),
                _ => None,
            })
            .chain(self.project.tracks.iter().filter_map(|track| {
                (!session)
                    .then_some(track.frozen.as_ref())
                    .flatten()
                    .map(|frozen| self.frozen_media_path(frozen))
            }))
            .collect::<Vec<_>>();
        let stream_live = plugin_mode == PluginGraphMode::Realtime;
        let stream_offline = plugin_mode == PluginGraphMode::Offline && !session;
        let prepared_override = if stream_live {
            self.prepared_live_media_override.take()
        } else {
            None
        };
        let preserve_prepared_missing = prepared_override.is_some();
        let mut resident_pcm = HashMap::new();
        for path in paths {
            if preserve_prepared_missing && !self.media.contains_key(&path) {
                // A prepared publication graph must not discover and load new
                // media synchronously on the UI thread. Missing paths stay
                // referenced and silent until a later worker preparation.
                continue;
            }
            // The background load already failed; do not repeat it here.
            if stream_live && self.plugin_starts.decode.failed.contains_key(&path) {
                continue;
            }
            // Skip missing media: its clip stays referenced and silent.
            let Ok(()) = self.decode_cached(&path) else {
                continue;
            };
            if !stream_live && !stream_offline {
                let prepared = &self.media[&path];
                if matches!(prepared.asset.as_ref(), AudioAsset::Streamed(_))
                    && let std::collections::hash_map::Entry::Vacant(entry) =
                        resident_pcm.entry(path)
                {
                    entry.insert(prepared.resident_frames()?);
                }
            }
        }
        if self.visible_clip_count() > self.visible_clip_limit() {
            return Err("too many clips".into());
        }
        let mut live_media = if stream_live {
            match prepared_override {
                Some(prepared) => prepared,
                None => self.prepare_live_media(session)?,
            }
        } else {
            PreparedLiveMedia::default()
        };
        if enable_live {
            self.prune_effect_params();
            self.prune_instrument_handles();
        }
        self.planned_live_adoptions.clear();
        // Parameters moved since the last capture live only in the running
        // workers; keep them in the project before those are replaced.
        if enable_plugins {
            self.report_plugin_worker_failures();
            self.capture_moved_plugin_states();
        }
        // Ownership of the running workers moves into this compile: an
        // unchanged insert re-registers its worker (adoption), the rest
        // retire with the graphs they belong to. Offline exports always
        // spawn their own isolated set.
        let mut previous_runtimes = HashMap::new();
        if enable_plugins {
            self.live_plugin_errors.clear();
            if plugin_mode == PluginGraphMode::Realtime {
                self.plugin_starts
                    .kept
                    .keep(&self.live_plugin_runtimes, &self.live_plugin_controls);
                previous_runtimes = std::mem::take(&mut self.live_plugin_runtimes);
                self.live_plugin_runtimes = HashMap::new();
            } else {
                self.live_plugin_runtimes.clear();
            }
            self.live_plugin_controls.clear();
        }
        if enable_live {
            self.soundfont_handles.clear();
        }
        let has_performance = self
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .any(|clip| clip.session_capture.is_some());
        let clock = if session || has_performance {
            Some(Arc::new(daw_engine::session::SessionClock::with_meter(
                &self.project.tempo_map,
                self.sample_rate,
                self.project.time_signature,
                &self.project.meter_changes,
            )?))
        } else {
            None
        };
        if enable_live {
            self.session_meters.clear();
            self.session_trace_readers.clear();
        }
        let mut trace_readers = Vec::new();
        let mut builder = GraphBuilder::new(self.sample_rate);
        let click_source = builder
            .project_timeline(
                &self.project.tempo_map,
                self.project.time_signature,
                &self.project.meter_changes,
            )
            .map_err(|err| format!("cannot compile project timeline: {err:?}"))?;
        let bpm = self
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |tempo| tempo.bpm());
        // DELAY and FILTER LFO sync to the opening tempo; a tempo change
        // rebuilds the graph.
        let opening_meter = self.opening_time_signature();
        let rack_tempo = daw_engine::beat_effects::RackTempo {
            bpm: bpm as f32,
            quarters_per_bar: opening_meter.numerator as f32 * 4.0
                / opening_meter.denominator.max(1) as f32,
        };
        let mut click = NodeSpec::audio(METRONOME_ID, click_source);
        click.gain = if self.project.metronome_enabled {
            self.project.metronome_volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        builder.add_node(click);
        let mut routes = vec![(METRONOME_ID, MASTER_ID)];
        // Nodes carrying each track's effect rack: sidechain sources and targets.
        let mut key_nodes = HashMap::<u64, Vec<u32>>::new();
        // External inserts live on a different node than built-in effects on
        // some audio tracks; their keys need their own target list.
        let mut plugin_key_nodes = HashMap::<u64, Vec<u32>>::new();
        let mut rack_key_routes = Vec::new();
        // Mixed audio racks run on the shared bus. Keep separate source
        // nodes for pre-FX input taps, but route sidechain keys via the rack.
        let mut shared_effect_nodes = HashMap::<u64, Vec<u32>>::new();
        // Post-fader endpoints for each channel. Audio tracks may have two
        // source nodes (clip/session lane and input monitor) or one shared
        // plug-in bus; both cases feed returns without duplicating sound.
        let mut send_nodes = HashMap::<u64, Vec<u32>>::new();
        // In project order: route order decides the graph's node order.
        let mut return_nodes = Vec::<(u64, u32)>::new();
        // Keep the original fader ID for sends, meters and selection. Bus
        // inputs route through the device chain before reaching that fader.
        let mut pad_output_routes = Vec::new();
        let mut rack_bus_inputs = HashMap::<u32, u32>::new();
        // Group buses and return channels compile alike: a bus node with the
        // channel's effects and plug-ins, routed to a parent bus or master.
        for group in self
            .project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Group | TrackKind::Return))
        {
            let node_id = if group.kind == TrackKind::Return {
                Self::return_node(group.id)?
            } else {
                Self::group_node(group.id)?
            };
            let mut bus = NodeSpec::returns(node_id);
            bus.gain = self.project.source_gain(group);
            bus.pan = group.pan;
            let expanded_rack = rack_uses_expanded_graph(group);
            let serial_effects = (!group.racks.is_empty() && !expanded_rack)
                .then(|| flatten_native_rack_chain(group));
            if expanded_rack {
                let input = compile_native_rack_bus(
                    &mut builder,
                    group,
                    &mut self.effect_params,
                    self.sample_rate,
                    rack_tempo,
                    enable_live,
                    node_id,
                    &mut spatial_budget,
                    &mut RackPluginBuild {
                        mode: plugin_mode,
                        rate: self.sample_rate,
                        adopt,
                        primary: true,
                        keys: &mut rack_key_routes,
                        warm: &mut self.plugin_starts,
                        planned: &mut self.planned_live_adoptions,
                        previous: &mut previous_runtimes,
                        runtimes: &mut self.live_plugin_runtimes,
                        controls: &mut self.live_plugin_controls,
                        manager: &mut self.plugin_manager,
                        error: &mut self.error,
                    },
                )?;
                rack_bus_inputs.insert(node_id, input);
            } else {
                bus.effects = effect_rack(
                    &mut self.effect_params,
                    enable_live,
                    group.id,
                    serial_effects.as_deref().unwrap_or(&group.effects),
                    self.sample_rate,
                    rack_tempo,
                    &mut spatial_budget,
                )?;
            }
            if enable_plugins {
                let mut latency = 0;
                for (index, insert) in group.live_inserts.iter().enumerate() {
                    if !insert.enabled
                        || self.plugin_manager.blocked_reason(&insert.bundle).is_some()
                    {
                        continue;
                    }
                    let prepared = if plugin_mode == PluginGraphMode::Offline {
                        Self::prepare_offline_insert(
                            insert,
                            group.id,
                            index,
                            node_id,
                            false,
                            self.sample_rate,
                        )
                    } else {
                        Self::prepare_live_insert(
                            &mut self.plugin_starts,
                            &mut previous_runtimes,
                            insert,
                            group.id,
                            index,
                            node_id,
                            false,
                            self.sample_rate,
                            adopt,
                        )
                    };
                    match prepared {
                        Ok((mut effect, _, runtime)) => {
                            latency += effect.declared_latency_samples();
                            Self::register_live_insert(
                                &mut self.live_plugin_runtimes,
                                &mut self.live_plugin_controls,
                                group.id,
                                index,
                                runtime,
                                true,
                            );
                            if insert.sidechain.is_some()
                                && let Some(slot) = plugin_key_slot(group, index)
                            {
                                effect.set_sidechain_slot(slot);
                            }
                            bus.effects.add_live(effect);
                        }
                        Err(err) => {
                            if plugin_mode == PluginGraphMode::Offline {
                                return Err(format!(
                                    "offline export could not load plug-in on '{}': {err}",
                                    group.name
                                ));
                            }
                            eprintln!("Rusty skipped unavailable group plug-in: {err}");
                            self.plugin_manager
                                .record_activation_failure(&insert.bundle, &err);
                            self.live_plugin_errors
                                .insert((group.id, insert.uid), err.message);
                        }
                    }
                }
                bus.latency_samples = latency;
            }
            if serial_effects.is_none()
                && let Some(chain) = &group.device_chain
            {
                bus.effects.reorder_effects(&chain.effects);
            }
            builder.add_node(bus);
            key_nodes.entry(group.id).or_default().push(node_id);
            plugin_key_nodes.entry(group.id).or_default().push(node_id);
            if group.kind == TrackKind::Return {
                return_nodes.push((group.id, node_id));
            } else {
                send_nodes.insert(group.id, vec![node_id]);
            }
            let destination = self
                .project
                .group_of(group)
                .map(|parent| Self::group_node(parent.id))
                .transpose()?
                .unwrap_or(MASTER_ID);
            routes.push((node_id, destination));
        }
        for (lane, track) in self.project.tracks.iter().enumerate() {
            let destination = self
                .project
                .group_of(track)
                .and_then(|parent| Self::group_node(parent.id).ok())
                .unwrap_or(MASTER_ID);
            if !session && let Some(frozen) = &track.frozen {
                let path = self.frozen_media_path(frozen);
                let Some(prepared) = self.media.get(&path) else {
                    // A missing frozen render keeps its reference and is silent.
                    continue;
                };
                let node_id = match track.kind {
                    TrackKind::Audio => Self::track_audio_node(track.id)?,
                    TrackKind::Midi => Self::track_midi_node(track.id)?,
                    _ => return Err(format!("unsupported frozen channel '{}'", track.name)),
                };
                let placement = Self::frozen_placement(prepared.frames());
                let source = match prepared.asset.as_ref() {
                    AudioAsset::Resident(asset) => daw_engine::LaneClipSource::Resident(
                        placement.resident(Arc::clone(&asset.frames)),
                    ),
                    AudioAsset::Streamed(_) if stream_live => {
                        let voice = live_media
                            .arrangement
                            .remove(&track.id)
                            .ok_or("missing prepared frozen arrangement voice")?;
                        daw_engine::LaneClipSource::Streamed(Box::new(voice))
                    }
                    AudioAsset::Streamed(asset) if stream_offline => {
                        let source =
                            daw_engine::OfflineLaneClip::new(placement, asset, path.clone())
                                .map_err(|error| format!("{}: {error}", path.display()))?;
                        daw_engine::LaneClipSource::Offline(Box::new(source))
                    }
                    AudioAsset::Streamed(_) => daw_engine::LaneClipSource::Resident(
                        placement.resident(Arc::clone(&resident_pcm[&path])),
                    ),
                };
                let mut spec = NodeSpec::audio(node_id, Source::prepared_clip_lane(vec![source]));
                spec.gain = self.project.source_gain(track);
                spec.pan = track.pan;
                builder.add_node(spec);
                key_nodes.insert(track.id, vec![node_id]);
                send_nodes.insert(track.id, vec![node_id]);
                routes.push((node_id, destination));
                continue;
            }
            match track.kind {
                TrackKind::Midi => {
                    // The track node is the dedicated live-MIDI monitor. In
                    // Session one more node, the lane, plays every slot clip
                    // of the track with one instrument and one effect chain.
                    let mut nodes = vec![(Self::track_midi_node(track.id)?, None)];
                    if session
                        && let Some(clock) = &clock
                        && !track.session_slots.is_empty()
                    {
                        let pads = track_pad_grooves(track);
                        let voices = track
                            .session_slots
                            .iter()
                            .map(|(&scene, clip)| {
                                let groove = self.clip_groove_plan(clip);
                                let (launch, row, scene) = self.session_launch_of(clip, scene);
                                daw_engine::session::SessionVoice::new_grooved(
                                    clip,
                                    groove.as_ref(),
                                    pads.as_ref(),
                                    &self.project.tempo_map,
                                )
                                .with_launch(launch, row, scene)
                                .with_envelopes(self.session_clip_envelopes(track, clip))
                            })
                            .collect();
                        let mut session_lane = Self::session_lane(
                            &mut self.session_meters,
                            self.session_active
                                .get(&track.id)
                                .map(|&clip| (clip, self.playhead_frame)),
                            clock,
                            lane,
                            voices,
                            self.project.follow_seed(),
                        );
                        if enable_live {
                            trace_readers.push((track.id, session_lane.enable_performance_trace()));
                        }
                        nodes.push((Self::session_midi_node(track.id)?, Some(session_lane)));
                    } else if let Some(clock) = &clock
                        && !session
                    {
                        let clips = self.performance_clips(track);
                        if !clips.is_empty() {
                            let pads = track_pad_grooves(track);
                            let voices = clips
                                .iter()
                                .map(|clip| {
                                    let groove = self.clip_groove_plan(clip);
                                    daw_engine::session::SessionVoice::new_grooved(
                                        clip,
                                        groove.as_ref(),
                                        pads.as_ref(),
                                        &self.project.tempo_map,
                                    )
                                    .with_envelopes(self.session_clip_envelopes(track, clip))
                                })
                                .collect();
                            let replay = self.performance_replay_cues(&clips);
                            let lane = daw_engine::session::SessionLane::new(
                                Arc::clone(clock),
                                lane,
                                voices,
                                None,
                            )
                            .with_performance_replay(replay);
                            nodes.push((Self::session_midi_node(track.id)?, Some(lane)));
                        }
                    }
                    for (id, session_lane) in nodes {
                        // The monitor owns plug-in state capture; the lane's
                        // instances restore the same saved state independently.
                        let primary = session_lane.is_none();
                        let rack = Self::instrument_rack(track);
                        let mut spec = if rack.is_some() {
                            NodeSpec::rack_midi(id)
                        } else {
                            NodeSpec::midi(id)
                        };
                        if !track.midi_effects.is_empty() {
                            spec.midi_fx = Some(Box::new(
                                daw_engine::MidiFxChain::from_effects_with_clock_and_scale(
                                    &track.midi_effects,
                                    self.project.midi_fx_seed(),
                                    self.sample_rate,
                                    rack_tempo.bpm,
                                    self.project.global_scale,
                                )
                                .with_time_signature(opening_meter),
                            ));
                        }
                        spec.gain = self.project.source_gain(track);
                        spec.session = session_lane;
                        spec.pan = track.pan;
                        spec.session_fader_audible = self.project.track_audible(track);
                        let legacy_syn1_cc74 = !self.midi_mpe_recording;
                        let mut sources = InstrumentSources {
                            sample_rate: self.sample_rate,
                            legacy_syn1_cc74,
                            soundfonts: &self.soundfonts,
                            instrument_tones: &self.instrument_tones,
                            lnf1_handles: if enable_live {
                                &mut self.lnf1_handles
                            } else {
                                &mut offline_lnf1_handles
                            },
                            native_handles: if enable_live {
                                &mut self.native_handles
                            } else {
                                &mut offline_native_handles
                            },
                            soundfont_handles: &mut self.soundfont_handles,
                            soundfont_error: &mut self.soundfont_error,
                            native_samples: &mut self.native_samples,
                            multi_samples: &mut self.multi_samples,
                            multi_handles: if enable_live {
                                &mut self.multi_handles
                            } else {
                                &mut offline_multi_handles
                            },
                            drum_rack_handles: if enable_live {
                                &mut self.drum_rack_handles
                            } else {
                                &mut offline_drum_handles
                            },
                            sampler_handles: if enable_live {
                                &mut self.sampler_handles
                            } else {
                                &mut offline_sampler_handles
                            },
                        };
                        if let Some(rack) = rack {
                            let mut fader =
                                NodeSpec::returns(Self::rack_midi_fader_node(track, id));
                            fader.gain = spec.gain;
                            fader.pan = spec.pan;
                            fader.session_fader_audible = spec.session_fader_audible;
                            spec.state_key = midi_source_state_key(
                                track,
                                sources.native_samples,
                                sources.soundfonts,
                                sources.instrument_tones,
                                enable_live,
                            );
                            builder.add_node(spec);
                            let rack_plugins = std::cell::RefCell::new(RackPluginBuild {
                                mode: plugin_mode,
                                rate: self.sample_rate,
                                adopt,
                                primary,
                                keys: &mut rack_key_routes,
                                warm: &mut self.plugin_starts,
                                planned: &mut self.planned_live_adoptions,
                                previous: &mut previous_runtimes,
                                runtimes: &mut self.live_plugin_runtimes,
                                controls: &mut self.live_plugin_controls,
                                manager: &mut self.plugin_manager,
                                error: &mut self.error,
                            });
                            let expanded = builder.add_instrument_rack(
                                id,
                                rack,
                                &mut |instrument, node_id| match instrument {
                                    RackInstrument::Plugin(insert) => rack_plugins
                                        .borrow_mut()
                                        .prepare(track, insert, node_id, true),
                                    native => {
                                        let node = sources.build_rack_instrument(
                                            track,
                                            native,
                                            node_id,
                                            enable_live,
                                        )?;
                                        if let RackInstrument::Native(device) = native
                                            && device.bank == DRUM_RACK_BANK
                                            && let Some(rack) = &device.drum_rack
                                            && matches!(node.source, Source::SoundFont { .. })
                                        {
                                            pad_output_routes.extend(rack.pad_outputs.iter().map(
                                                |(&pad, &destination)| {
                                                    (node_id, pad, track.id, destination)
                                                },
                                            ));
                                        }
                                        Ok(node)
                                    }
                                },
                                &mut |device, node_id| {
                                    let effect = match device {
                                        RackDevice::Builtin(effect) => effect,
                                        RackDevice::Plugin(insert) => {
                                            return rack_plugins
                                                .borrow_mut()
                                                .prepare(track, insert, node_id, false);
                                        }
                                        RackDevice::Rack(_) => unreachable!(
                                            "nested racks expand before insert preparation"
                                        ),
                                    };
                                    let mut node = NodeSpec::returns(node_id);
                                    node.effects = effect_rack(
                                        &mut self.effect_params,
                                        enable_live,
                                        track.id,
                                        std::slice::from_ref(effect),
                                        self.sample_rate,
                                        rack_tempo,
                                        &mut spatial_budget,
                                    )?;
                                    Ok(node)
                                },
                            )?;
                            let mut rack_plugins = rack_plugins.into_inner();
                            rack_plugins.record_keys(track, rack, &expanded);
                            let output = compile_native_rack_chain(
                                &mut builder,
                                track,
                                &mut self.effect_params,
                                self.sample_rate,
                                rack_tempo,
                                enable_live,
                                id,
                                expanded.output,
                                &mut spatial_budget,
                                &mut rack_plugins,
                            )?;
                            let fader_id = fader.id;
                            builder
                                .add_node(fader)
                                .route(output, fader_id, 1.0)
                                .gate_with_midi_rack(id, fader_id);
                            let pre_fx = if session
                                && self.project.tracks.iter().any(|listener| {
                                    listener.input_tap
                                        == Some(AudioInputTap::Track {
                                            track_id: track.id,
                                            stage: TrackTapStage::PreFx,
                                        })
                                }) {
                                let tap = GraphBuilder::rack_instrument_pre_fx_node(id, rack.uid);
                                builder
                                    .add_node(NodeSpec::returns(tap))
                                    .route(expanded.output, tap, 1.0)
                                    .gate_with_midi_rack(id, tap);
                                tap
                            } else {
                                expanded.output
                            };
                            rack_bus_inputs.insert(fader_id, pre_fx);
                            key_nodes.entry(track.id).or_default().push(fader_id);
                            send_nodes.entry(track.id).or_default().push(fader_id);
                            routes.push((fader_id, destination));
                            continue;
                        }
                        spec.effects = effect_rack(
                            &mut self.effect_params,
                            enable_live,
                            track.id,
                            &track.effects,
                            self.sample_rate,
                            rack_tempo,
                            &mut spatial_budget,
                        )?;
                        let mut uses_live_instrument = false;
                        let instrument_index = track.live_instrument_index();
                        if enable_plugins
                            && let Some(index) = instrument_index
                            && let Some(insert) = track.live_inserts.get(index)
                            && insert.enabled
                            && self.plugin_manager.blocked_reason(&insert.bundle).is_none()
                        {
                            let prepared = if plugin_mode == PluginGraphMode::Offline {
                                Self::prepare_offline_insert(
                                    insert,
                                    track.id,
                                    index,
                                    id,
                                    true,
                                    self.sample_rate,
                                )
                            } else {
                                Self::prepare_live_insert(
                                    &mut self.plugin_starts,
                                    &mut previous_runtimes,
                                    insert,
                                    track.id,
                                    index,
                                    id,
                                    true,
                                    self.sample_rate,
                                    adopt,
                                )
                            };
                            match prepared {
                                Ok((mut instrument, _, runtime)) => {
                                    // The external plugin is the sound source: no doubled sine.
                                    spec.source = Source::Silence;
                                    uses_live_instrument = true;
                                    spec.latency_samples = instrument.declared_latency_samples();
                                    // State capture addresses the track's monitor
                                    // instance; transient Session voices restore the
                                    // same saved state independently.
                                    Self::register_live_insert(
                                        &mut self.live_plugin_runtimes,
                                        &mut self.live_plugin_controls,
                                        track.id,
                                        index,
                                        runtime,
                                        primary,
                                    );
                                    spec.effects
                                        .set_input_instrument(instrument, spec.latency_samples);
                                }
                                Err(err) => {
                                    if plugin_mode == PluginGraphMode::Offline {
                                        return Err(format!(
                                            "offline export could not load instrument on '{}': {err}",
                                            track.name
                                        ));
                                    }
                                    eprintln!("Rusty skipped unavailable instrument: {err}");
                                    self.plugin_manager
                                        .record_activation_failure(&insert.bundle, &err);
                                    self.live_plugin_errors
                                        .insert((track.id, insert.uid), err.message);
                                }
                            }
                        }
                        // Plug-in effects after the instrument, in order.
                        if enable_plugins {
                            for (index, insert) in track.live_inserts.iter().enumerate() {
                                if Some(index) == instrument_index
                                    || !insert.enabled
                                    || self.plugin_manager.blocked_reason(&insert.bundle).is_some()
                                {
                                    continue;
                                }
                                let prepared = if plugin_mode == PluginGraphMode::Offline {
                                    Self::prepare_offline_insert(
                                        insert,
                                        track.id,
                                        index,
                                        id,
                                        false,
                                        self.sample_rate,
                                    )
                                } else {
                                    Self::prepare_live_insert(
                                        &mut self.plugin_starts,
                                        &mut previous_runtimes,
                                        insert,
                                        track.id,
                                        index,
                                        id,
                                        false,
                                        self.sample_rate,
                                        adopt,
                                    )
                                };
                                match prepared {
                                    Ok((mut effect, _, runtime)) => {
                                        spec.latency_samples += effect.declared_latency_samples();
                                        Self::register_live_insert(
                                            &mut self.live_plugin_runtimes,
                                            &mut self.live_plugin_controls,
                                            track.id,
                                            index,
                                            runtime,
                                            primary,
                                        );
                                        if insert.sidechain.is_some()
                                            && let Some(slot) = plugin_key_slot(track, index)
                                        {
                                            effect.set_sidechain_slot(slot);
                                        }
                                        spec.effects.add_live(effect);
                                    }
                                    Err(err) => {
                                        if plugin_mode == PluginGraphMode::Offline {
                                            return Err(format!(
                                                "offline export could not load plug-in on '{}': {err}",
                                                track.name
                                            ));
                                        }
                                        eprintln!(
                                            "rusty skipped unavailable plug-in effect: {err}"
                                        );
                                        self.plugin_manager
                                            .record_activation_failure(&insert.bundle, &err);
                                        self.live_plugin_errors
                                            .insert((track.id, insert.uid), err.message);
                                    }
                                }
                            }
                        }
                        plugin_key_nodes.entry(track.id).or_default().push(id);
                        if let Some(chain) = &track.device_chain {
                            spec.effects.reorder_effects(&chain.effects);
                        }
                        // Native devices and SoundFont presets share one factory
                        // (studio_instrument_sources.rs). Preset changes swap in
                        // through lock-free handles without a rebuild.
                        if !uses_live_instrument
                            && let Some(instrument) = track.instrument.as_ref()
                            && let Some(source) =
                                sources.build(track.id, instrument, id, enable_live)
                        {
                            spec.source = match source {
                                Source::SoundFont { instrument: voice }
                                    if instrument.native_device().is_some() =>
                                {
                                    Source::SoundFont {
                                        instrument:
                                            daw_engine::instruments::AutomatedInstrument::wrap(
                                                instrument, voice,
                                            ),
                                    }
                                }
                                source => source,
                            };
                        }
                        if !uses_live_instrument
                            && legacy_syn1_cc74
                            && track
                                .instrument
                                .as_ref()
                                .is_some_and(|device| device.bank == daw_core::SYN1_BANK)
                        {
                            spec.set_legacy_syn1_cc74(true);
                        }
                        if let Some(rack) = track
                            .instrument
                            .as_ref()
                            .filter(|device| device.bank == DRUM_RACK_BANK)
                            .and_then(|device| device.drum_rack.as_ref())
                            && matches!(spec.source, Source::SoundFont { .. })
                        {
                            pad_output_routes.extend(
                                rack.pad_outputs
                                    .iter()
                                    .map(|(&pad, &destination)| (id, pad, track.id, destination)),
                            );
                        }
                        let mut channels = note_expression_channels(track);
                        if track.pitch_bend_range != daw_core::DEFAULT_PITCH_BEND_RANGE {
                            channels[0] = true;
                        }
                        if self.midi_mpe_recording {
                            channels[1..].fill(true);
                        }
                        for (channel, enabled) in channels.into_iter().enumerate() {
                            if enabled {
                                spec.apply_pitch_bend_range_on_channel(
                                    channel as u8,
                                    track.pitch_bend_range,
                                );
                            }
                        }
                        // A Session lane adds its clips to this key (graph build).
                        spec.state_key = if uses_live_instrument {
                            daw_engine::graph::STATE_KEY_NEVER
                        } else {
                            midi_source_state_key(
                                track,
                                &mut self.native_samples,
                                &self.soundfonts,
                                &self.instrument_tones,
                                enable_live,
                            )
                        };
                        builder.add_node(spec);
                        key_nodes.entry(track.id).or_default().push(id);
                        send_nodes.entry(track.id).or_default().push(id);
                        routes.push((id, destination));
                    }
                }
                TrackKind::Audio => {
                    // The shared audio-insert bus owns the channel fader.
                    // Both clips and input monitoring feed the same inserts.
                    let expanded_rack = rack_uses_expanded_graph(track);
                    let serial_effects = (!track.racks.is_empty() && !expanded_rack)
                        .then(|| flatten_native_rack_chain(track));
                    let mixed_rack = track.has_interleaved_effects() || expanded_rack;
                    let source_effects = if mixed_rack {
                        &[][..]
                    } else {
                        serial_effects.as_deref().unwrap_or(&track.effects)
                    };
                    let mut audio_destination = destination;
                    let mut post_fader_bus = None;
                    if Self::audio_uses_insert_bus(track) {
                        let node_id = Self::live_audio_bus_node(track.id)?;
                        let mut bus = NodeSpec::returns(node_id);
                        bus.gain = self.project.source_gain(track);
                        bus.pan = track.pan;
                        bus.session_fader_audible = self.project.track_audible(track);
                        if mixed_rack && !expanded_rack {
                            bus.effects = effect_rack(
                                &mut self.effect_params,
                                enable_live,
                                track.id,
                                &track.effects,
                                self.sample_rate,
                                rack_tempo,
                                &mut spatial_budget,
                            )?;
                            shared_effect_nodes.insert(track.id, vec![node_id]);
                        }
                        for (index, insert) in track
                            .live_inserts
                            .iter()
                            .enumerate()
                            .filter(|_| enable_plugins)
                        {
                            if !insert.enabled
                                || self.plugin_manager.blocked_reason(&insert.bundle).is_some()
                            {
                                continue;
                            }
                            let prepared = if plugin_mode == PluginGraphMode::Offline {
                                Self::prepare_offline_insert(
                                    insert,
                                    track.id,
                                    index,
                                    node_id,
                                    false,
                                    self.sample_rate,
                                )
                            } else {
                                Self::prepare_live_insert(
                                    &mut self.plugin_starts,
                                    &mut previous_runtimes,
                                    insert,
                                    track.id,
                                    index,
                                    node_id,
                                    false,
                                    self.sample_rate,
                                    adopt,
                                )
                            };
                            match prepared {
                                Ok((mut effect, _, runtime)) => {
                                    bus.latency_samples += effect.declared_latency_samples();
                                    Self::register_live_insert(
                                        &mut self.live_plugin_runtimes,
                                        &mut self.live_plugin_controls,
                                        track.id,
                                        index,
                                        runtime,
                                        true,
                                    );
                                    if insert.sidechain.is_some()
                                        && let Some(slot) = plugin_key_slot(track, index)
                                    {
                                        effect.set_sidechain_slot(slot);
                                    }
                                    bus.effects.add_live(effect);
                                }
                                Err(err) => {
                                    if plugin_mode == PluginGraphMode::Offline {
                                        return Err(format!(
                                            "offline export could not load plug-in on '{}': {err}",
                                            track.name
                                        ));
                                    }
                                    eprintln!("Rusty skipped unavailable audio plug-in: {err}");
                                    self.plugin_manager
                                        .record_activation_failure(&insert.bundle, &err);
                                    self.live_plugin_errors
                                        .insert((track.id, insert.uid), err.message);
                                }
                            }
                        }
                        if serial_effects.is_none()
                            && let Some(chain) = &track.device_chain
                        {
                            bus.effects.reorder_effects(&chain.effects);
                        }
                        builder.add_node(bus);
                        routes.push((node_id, destination));
                        audio_destination = if expanded_rack {
                            compile_native_rack_bus(
                                &mut builder,
                                track,
                                &mut self.effect_params,
                                self.sample_rate,
                                rack_tempo,
                                enable_live,
                                node_id,
                                &mut spatial_budget,
                                &mut RackPluginBuild {
                                    mode: plugin_mode,
                                    rate: self.sample_rate,
                                    adopt,
                                    primary: true,
                                    keys: &mut rack_key_routes,
                                    warm: &mut self.plugin_starts,
                                    planned: &mut self.planned_live_adoptions,
                                    previous: &mut previous_runtimes,
                                    runtimes: &mut self.live_plugin_runtimes,
                                    controls: &mut self.live_plugin_controls,
                                    manager: &mut self.plugin_manager,
                                    error: &mut self.error,
                                },
                            )?
                        } else {
                            node_id
                        };
                        post_fader_bus = Some(node_id);
                        send_nodes.insert(track.id, vec![node_id]);
                        plugin_key_nodes.entry(track.id).or_default().push(node_id);
                    }
                    // Input monitoring: always present, gated by MON. The
                    // node runs the track's own effects, fader, pan and group,
                    // so a live input is heard exactly like the clips.
                    let monitor_id = Self::monitor_node(track.id)?;
                    let mut node = if track.input_tap.is_some() {
                        NodeSpec::returns(monitor_id)
                    } else if plugin_mode == PluginGraphMode::Offline {
                        NodeSpec::audio(monitor_id, Source::Silence)
                    } else {
                        let monitor = Arc::clone(
                            self.track_monitors
                                .entry(track.id)
                                .or_insert_with(|| Arc::new(RecordingMonitor::new())),
                        );
                        #[cfg(feature = "native-pipewire")]
                        let source = if plugin_mode != PluginGraphMode::Offline
                            && self.backend == Backend::PipeWire
                        {
                            Source::PipeWireInput {
                                capture: Arc::clone(&self.pipewire.capture),
                                channels: pipewire_track_channels(&self.pipewire, track),
                                cursor: self.pipewire.capture.monitor().next_index(),
                                fallback_cursor: monitor.clocked_cursor(self.buffer_frames),
                                fallback: monitor,
                            }
                        } else {
                            Source::LiveInput {
                                cursor: monitor.clocked_cursor(self.buffer_frames),
                                monitor,
                            }
                        };
                        #[cfg(not(feature = "native-pipewire"))]
                        let source = Source::LiveInput {
                            cursor: monitor.clocked_cursor(self.buffer_frames),
                            monitor,
                        };
                        NodeSpec::audio(monitor_id, source)
                    };
                    node.gain = self.monitor_gain(track);
                    if post_fader_bus.is_none() {
                        node.pan = track.pan;
                    }
                    node.effects = effect_rack(
                        &mut self.effect_params,
                        enable_live,
                        track.id,
                        source_effects,
                        self.sample_rate,
                        rack_tempo,
                        &mut spatial_budget,
                    )?;
                    if serial_effects.is_none()
                        && let Some(chain) = &track.device_chain
                    {
                        node.effects.reorder_effects(&chain.effects);
                    }
                    builder.add_node(node);
                    key_nodes.entry(track.id).or_default().push(monitor_id);
                    if post_fader_bus.is_none() {
                        send_nodes.entry(track.id).or_default().push(monitor_id);
                    }
                    routes.push((monitor_id, audio_destination));
                    if !session {
                        // Arrangement: one node per track plays all its clips, so
                        // the track's effects run once and clips add no nodes.
                        let mut lane = Vec::new();
                        for clip in track
                            .clips
                            .iter()
                            .filter(|clip| clip.session_capture.is_none())
                        {
                            let ClipKind::Audio(audio) = &clip.kind else {
                                continue;
                            };
                            let Some(prepared) = self.media.get(&audio.source) else {
                                // Missing media stays referenced and silent.
                                continue;
                            };
                            let placement = self.arrangement_audio_placement(clip, audio)?;
                            if let Some(voice) = beats_lane_clip(
                                &self.project,
                                self.sample_rate,
                                clip,
                                audio,
                                prepared,
                                placement,
                                plugin_mode,
                                &mut self.error,
                            )? {
                                lane.push(daw_engine::LaneClipSource::Beats(Box::new(voice)));
                                continue;
                            }
                            // A stretch clip renders through the warp voice, read
                            // from resident PCM or the streamed media cache. A
                            // realtime failure plays it unwarped; an export fails.
                            let warped = match (prepared.asset.as_ref(), audio.stretch_settings()) {
                                (asset, Some(warp)) => {
                                    let params = warp_params(
                                        clip.id,
                                        warp,
                                        self.project
                                            .tempo_map
                                            .tempo_at(clip.start)
                                            .map_or(120.0, |tempo| tempo.bpm()),
                                    );
                                    let mode = if plugin_mode == PluginGraphMode::Offline {
                                        daw_engine::WarpMode::Offline
                                    } else {
                                        daw_engine::WarpMode::Realtime
                                    };
                                    let voice = if stream_live
                                        && matches!(asset, AudioAsset::Streamed(_))
                                    {
                                        live_media.warped.remove(&clip.id).unwrap_or_else(|| {
                                            Err("missing prepared streamed warp voice".into())
                                        })
                                    } else {
                                        compile_warp_map(
                                            warp,
                                            clip,
                                            placement,
                                            prepared.frames(),
                                            &self.project,
                                            self.sample_rate,
                                        )
                                        .and_then(|map| {
                                            let frames = match asset {
                                                AudioAsset::Resident(asset) => {
                                                    Arc::clone(&asset.frames)
                                                }
                                                AudioAsset::Streamed(asset)
                                                    if stream_live || stream_offline =>
                                                {
                                                    return new_streamed_warped_voice(
                                                        &audio.source,
                                                        placement,
                                                        asset,
                                                        self.sample_rate,
                                                        params,
                                                        mode,
                                                        self.playhead_frame,
                                                        map,
                                                    );
                                                }
                                                AudioAsset::Streamed(_) => {
                                                    Arc::clone(&resident_pcm[&audio.source])
                                                }
                                            };
                                            match map {
                                                Some(map) => {
                                                    daw_engine::WarpedLaneClip::new_mapped(
                                                        placement,
                                                        frames,
                                                        self.sample_rate,
                                                        params,
                                                        mode,
                                                        self.playhead_frame,
                                                        map,
                                                    )
                                                }
                                                None => daw_engine::WarpedLaneClip::new(
                                                    placement,
                                                    frames,
                                                    self.sample_rate,
                                                    params,
                                                    mode,
                                                    self.playhead_frame,
                                                ),
                                            }
                                            .map_err(|error| error.to_string())
                                        })
                                    };
                                    match (voice, plugin_mode) {
                                        (Ok(voice), _) => Some(voice),
                                        // An export must not silently render a clip
                                        // that was asked to be warped as unwarped audio.
                                        (Err(error), PluginGraphMode::Offline) => {
                                            return Err(format!(
                                                "{}: warp voice could not be created: {error}",
                                                audio.source.display()
                                            ));
                                        }
                                        // Realtime plays unwarped; the failure is
                                        // surfaced by the caller's status message.
                                        (Err(error), _) => {
                                            self.error = Some(format!(
                                                "{}: warp unavailable: {error}",
                                                audio.source.display()
                                            ));
                                            None
                                        }
                                    }
                                }
                                _ => None,
                            };
                            let clip = match warped {
                                Some(voice) => daw_engine::LaneClipSource::Warped(Box::new(voice)),
                                None => match prepared.asset.as_ref() {
                                    AudioAsset::Resident(asset) => {
                                        daw_engine::LaneClipSource::Resident(
                                            placement.resident(Arc::clone(&asset.frames)),
                                        )
                                    }
                                    AudioAsset::Streamed(_) if stream_live => {
                                        let voice = live_media
                                            .arrangement
                                            .remove(&clip.id)
                                            .ok_or("missing prepared arrangement voice")?;
                                        daw_engine::LaneClipSource::Streamed(Box::new(voice))
                                    }
                                    AudioAsset::Streamed(asset) if stream_offline => {
                                        let source = daw_engine::OfflineLaneClip::new(
                                            placement,
                                            asset,
                                            audio.source.clone(),
                                        )
                                        .map_err(|error| {
                                            format!("{}: {error}", audio.source.display())
                                        })?;
                                        daw_engine::LaneClipSource::Offline(Box::new(source))
                                    }
                                    AudioAsset::Streamed(_) => {
                                        daw_engine::LaneClipSource::Resident(
                                            placement
                                                .resident(Arc::clone(&resident_pcm[&audio.source])),
                                        )
                                    }
                                },
                            };
                            lane.push(clip);
                        }
                        let id = Self::track_audio_node(track.id)?;
                        let mut spec = NodeSpec::audio(id, Source::prepared_clip_lane(lane));
                        if let Some(clock) = &clock {
                            let clips = self.performance_clips(track);
                            if !clips.is_empty() {
                                let voices = clips
                                    .iter()
                                    .map(|clip| {
                                        self.performance_audio_voice(
                                            track,
                                            clip,
                                            &mut live_media,
                                            &resident_pcm,
                                            stream_live,
                                            stream_offline,
                                        )
                                    })
                                    .collect::<Result<Vec<_>, _>>()?;
                                let replay = self.performance_replay_cues(&clips);
                                spec.session = Some(
                                    daw_engine::session::SessionLane::new(
                                        Arc::clone(clock),
                                        0,
                                        voices,
                                        None,
                                    )
                                    .with_performance_replay(replay),
                                );
                                spec.session_fader_audible = self.project.track_audible(track);
                            }
                        }
                        if post_fader_bus.is_none() {
                            spec.gain = self.project.source_gain(track);
                            spec.pan = track.pan;
                        }
                        spec.effects = effect_rack(
                            &mut self.effect_params,
                            enable_live,
                            track.id,
                            source_effects,
                            self.sample_rate,
                            rack_tempo,
                            &mut spatial_budget,
                        )?;
                        if serial_effects.is_none()
                            && let Some(chain) = &track.device_chain
                        {
                            spec.effects.reorder_effects(&chain.effects);
                        }
                        builder.add_node(spec);
                        key_nodes.entry(track.id).or_default().push(id);
                        if post_fader_bus.is_none() {
                            send_nodes.entry(track.id).or_default().push(id);
                        }
                        routes.push((id, audio_destination));
                        continue;
                    }
                    // Session: one lane node plays every slot clip of the
                    // track, so the track's effects run once.
                    let Some(clock) = &clock else { continue };
                    if track.session_slots.is_empty() {
                        continue;
                    }
                    let mut voices = Vec::with_capacity(track.session_slots.len());
                    for (&scene, clip) in &track.session_slots {
                        let ClipKind::Audio(audio) = &clip.kind else {
                            continue;
                        };
                        let Some(prepared) = self.media.get(&audio.source) else {
                            // Missing media stays referenced and silent.
                            continue;
                        };
                        let placement = self.session_audio_placement(clip, audio);
                        let loop_frames = placement
                            .end_frame
                            .saturating_sub(placement.start_frame)
                            .max(1);
                        let voice = match prepared.asset.as_ref() {
                            AudioAsset::Streamed(_) if stream_live => live_media
                                .session
                                .remove(&clip.id)
                                .ok_or("missing prepared session voice")?,
                            asset => daw_engine::session::SessionVoice::new(clip).with_audio(
                                Source::LoopedSamples {
                                    frames: match asset {
                                        AudioAsset::Resident(asset) => Arc::clone(&asset.frames),
                                        AudioAsset::Streamed(_) => {
                                            Arc::clone(&resident_pcm[&audio.source])
                                        }
                                    },
                                    start_frame: placement.start_frame,
                                    loop_frames,
                                    source_offset_frames: placement.source_offset_frames,
                                    gain: placement.gain,
                                    fade_in_frames: placement.fade_in_frames,
                                    fade_out_frames: placement.fade_out_frames,
                                    play: placement.play,
                                },
                            ),
                        };
                        let (launch, row, scene) = self.session_launch_of(clip, scene);
                        voices.push(
                            voice
                                .with_launch(launch, row, scene)
                                .with_envelopes(self.session_clip_envelopes(track, clip)),
                        );
                    }
                    let id = Self::track_audio_node(track.id)?;
                    let mut spec = NodeSpec::audio(id, Source::Silence);
                    spec.session_fader_audible = self.project.track_audible(track);
                    if post_fader_bus.is_none() {
                        spec.gain = self.project.source_gain(track);
                        spec.pan = track.pan;
                    }
                    let mut session_lane = Self::session_lane(
                        &mut self.session_meters,
                        self.session_active
                            .get(&track.id)
                            .map(|&clip| (clip, self.playhead_frame)),
                        clock,
                        lane,
                        voices,
                        self.project.follow_seed(),
                    );
                    if enable_live {
                        trace_readers.push((track.id, session_lane.enable_performance_trace()));
                    }
                    spec.session = Some(session_lane);
                    spec.effects = effect_rack(
                        &mut self.effect_params,
                        enable_live,
                        track.id,
                        source_effects,
                        self.sample_rate,
                        rack_tempo,
                        &mut spatial_budget,
                    )?;
                    if serial_effects.is_none()
                        && let Some(chain) = &track.device_chain
                    {
                        spec.effects.reorder_effects(&chain.effects);
                    }
                    builder.add_node(spec);
                    key_nodes.entry(track.id).or_default().push(id);
                    if post_fader_bus.is_none() {
                        send_nodes.entry(track.id).or_default().push(id);
                    }
                    routes.push((id, audio_destination));
                }
                TrackKind::Group | TrackKind::Return | TrackKind::Master => {}
            }
        }
        let mut live_routes = Vec::new();
        for track in &self.project.tracks {
            if !session && track.frozen.is_some() {
                continue;
            }
            let Some(AudioInputTap::Track { track_id, stage }) = track.input_tap else {
                continue;
            };
            let tap_node = Self::tap_input_node(track.id)?;
            builder.add_node(NodeSpec::returns(tap_node));
            let Some(source) = self
                .project
                .tracks
                .iter()
                .find(|source| source.id == track_id)
            else {
                continue; // An unresolved saved source stays silent.
            };
            let monitor = Self::monitor_node(track.id)?;
            builder.route(tap_node, monitor, 1.0);
            let mixed = stage == TrackTapStage::PostMixer
                || (stage == TrackTapStage::PostFx
                    && source.kind == TrackKind::Audio
                    && Self::audio_uses_insert_bus(source));
            let nodes = if mixed && source.kind != TrackKind::Return {
                &send_nodes
            } else {
                &key_nodes
            };
            // The live input of a tapped track passes only while its own MON
            // is on. The route always exists, so MON moves a gain here too and
            // a running graph never needs a rebuild to go silent.
            let monitor_source = (source.kind == TrackKind::Audio)
                .then(|| Self::monitor_node(source.id))
                .transpose()?;
            for &node in nodes.get(&source.id).into_iter().flatten() {
                let inlet = if stage == TrackTapStage::PreFx {
                    rack_bus_inputs.get(&node).copied().unwrap_or(node)
                } else {
                    node
                };
                let mut gain = 1.0;
                if Some(node) == monitor_source {
                    gain = f32::from(self.input_monitors.live(source));
                    live_routes.push(LiveRoute {
                        from: inlet,
                        to: tap_node,
                        send: None,
                        tap_source: Some(source.id),
                        gain,
                        pre_fader: false,
                        automation_audible: None,
                        session_audible: None,
                    });
                }
                match stage {
                    TrackTapStage::PreFx => builder.route_pre_fx_gain(inlet, tap_node, gain),
                    TrackTapStage::PostFx => builder.route_pre_fader(node, tap_node, gain),
                    TrackTapStage::PostMixer => builder.route(node, tap_node, gain),
                };
            }
        }
        // Every channel that can send gets a route to every return, silent
        // until its send knob is turned, so knob moves never recompile
        // (SetRouteGain ramps them). A pre-fader send taps the post-effects,
        // pre-fader signal of the nodes that carry the track's effects.
        for track in &self.project.tracks {
            if !sends_to_returns(track.kind) {
                continue;
            }
            for &(return_id, destination) in &return_nodes {
                let destination = rack_bus_inputs
                    .get(&destination)
                    .copied()
                    .unwrap_or(destination);
                let pre_fader = track
                    .sends
                    .iter()
                    .any(|send| send.return_id == return_id && send.pre_fader);
                let sources = if pre_fader
                    && !(track.kind == TrackKind::Audio && Self::audio_uses_insert_bus(track))
                {
                    key_nodes.get(&track.id)
                } else {
                    send_nodes.get(&track.id)
                };
                for &source in sources.into_iter().flatten() {
                    let gain = Self::send_route_gain(
                        &self.project,
                        &self.input_monitors,
                        track,
                        return_id,
                        source,
                    );
                    live_routes.push(LiveRoute {
                        from: source,
                        to: destination,
                        send: Some((track.id, return_id)),
                        tap_source: None,
                        gain,
                        pre_fader,
                        automation_audible: None,
                        session_audible: None,
                    });
                    if pre_fader {
                        builder.route_pre_fader(source, destination, gain);
                    } else {
                        builder.route(source, destination, gain);
                    }
                }
            }
        }
        let mut master = NodeSpec::master(MASTER_ID);
        master.gain = master_gain(&self.project.master);
        master.effects = effect_rack(
            &mut self.effect_params,
            enable_live,
            MASTER_CHANNEL_KEY,
            &self.project.master.effects,
            self.sample_rate,
            rack_tempo,
            &mut spatial_budget,
        )?;
        builder.add_node(master);
        let hardware_nodes = if enable_live {
            self.hardware_outputs
                .compile(&mut builder, &send_nodes, &return_nodes)
        } else {
            HashMap::new()
        };
        // A soloed return (and no soloed track) cuts the channels' direct
        // path to the master; their sends keep feeding the return.
        let cut = self.project.direct_outputs_cut();
        let exported_nodes = export_channel.map(|id| {
            return_nodes
                .iter()
                .find(|&&(track, _)| track == id)
                .map(|&(_, node)| vec![node])
                .unwrap_or_else(|| send_nodes.get(&id).cloned().unwrap_or_default())
        });
        if let Some(nodes) = &exported_nodes {
            for &node in nodes {
                if !routes.contains(&(node, MASTER_ID)) {
                    routes.push((node, MASTER_ID));
                }
            }
        }
        for (from, destination) in routes {
            let to = hardware_nodes.get(&from).copied().unwrap_or(destination);
            let direct = (to == MASTER_ID || to != destination)
                && from != METRONOME_ID
                && !return_nodes.iter().any(|&(_, node)| node == from);
            let gain = match &exported_nodes {
                Some(nodes) if to == MASTER_ID => {
                    f32::from(nodes.contains(&from) && !(cut && direct))
                }
                _ if cut && direct => 0.0,
                _ => 1.0,
            };
            if direct {
                live_routes.push(LiveRoute {
                    from,
                    to,
                    send: None,
                    tap_source: None,
                    gain,
                    pre_fader: false,
                    automation_audible: None,
                    session_audible: None,
                });
            }
            let inlet = rack_bus_inputs.get(&to).copied().unwrap_or(to);
            builder.route(from, inlet, gain);
        }
        let mut live_pad_routes = Vec::new();
        for (from, pad, source, destination) in pad_output_routes {
            if usize::from(pad) >= daw_core::drum_rack::DRUM_TOTAL_PADS {
                continue;
            }
            let Some(track) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == destination)
            else {
                continue;
            };
            let bus = match track.kind {
                TrackKind::Group => Self::group_node(track.id)?,
                TrackKind::Return => Self::return_node(track.id)?,
                _ => continue,
            };
            let inlet = rack_bus_inputs.get(&bus).copied().unwrap_or(bus);
            let audible = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == source)
                .is_some_and(|source| self.project.drum_pad_output_audible(source, track));
            builder.route_drum_pad(from, pad, inlet, f32::from(audible));
            live_pad_routes.push(LivePadRoute {
                from,
                pad,
                source,
                destination,
                audible,
            });
        }
        key_nodes.extend(shared_effect_nodes);
        add_sidechain_routes(
            &mut builder,
            &self.project,
            &key_nodes,
            &plugin_key_nodes,
            rack_key_routes,
        );
        let mut graph = builder
            .build()
            .map_err(|err| format!("cannot compile audio graph: {err:?}"))?;
        if session {
            for route in &mut live_routes {
                if route.send.is_some() && route.pre_fader {
                    let audible = route.send_audible(&self.project, &self.input_monitors);
                    graph.set_session_send_audible(route.from, route.to, audible);
                    route.session_audible = Some(audible);
                }
            }
        }
        if self.view == View::Arrangement {
            for route in &mut live_routes {
                if route.send_lane(&self.project).is_some() {
                    let audible = route.send_audible(&self.project, &self.input_monitors);
                    graph.gate_route(route.from, route.to, audible);
                    route.automation_audible = Some(audible);
                }
            }
        }
        if let Some((_, error)) = graph.impulse_response_error() {
            if plugin_mode == PluginGraphMode::Offline {
                return Err(error.to_string());
            }
            if enable_live {
                self.error = Some(error.to_string());
            }
        }
        graph.set_spatial_reservation(spatial_budget.reserved);
        if enable_live {
            self.session_trace_readers = trace_readers;
            self.session_mix_reader = session.then(|| graph.enable_session_mix_trace());
            self.live_routes = live_routes;
            self.live_pad_routes = live_pad_routes;
        } else {
            self.offline_routes = live_routes;
        }
        if stream_live
            && self.media_loader.streaming_enabled()
            && let Some((_, transport)) = &self.media_transport
        {
            graph.set_media_underruns(transport.underrun_counter());
        }
        Ok(graph)
    }

    fn compiled_midi_events(&self) -> Vec<(u64, EngineCommand)> {
        if self.view == View::Session {
            return Vec::new(); // Session voices own their render-thread MIDI schedules.
        }
        let midi_clips: usize = self
            .project
            .tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Midi && track.frozen.is_none())
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.session_capture.is_none() && matches!(clip.kind, ClipKind::Midi(_)))
            .count();
        let mut events = Vec::with_capacity(midi_clips.saturating_mul(16));
        for track in &self.project.tracks {
            if track.kind != TrackKind::Midi || track.frozen.is_some() {
                continue;
            }
            let Ok(node) = Self::track_midi_node(track.id) else {
                continue;
            };
            // Time order, so a clip's controller reset at its end lands before
            // the next clip's first value on a shared frame.
            let mut clips: Vec<&Clip> = track
                .clips
                .iter()
                .filter(|clip| clip.session_capture.is_none())
                .collect();
            clips.sort_by_key(|clip| clip.start.ticks());
            // Drum-pad swing, built once per track.
            let pads = track_pad_grooves(track);
            for clip in clips {
                let ClipKind::Midi(midi) = &clip.kind else {
                    continue;
                };
                // Groove is applied here, non-destructively, on the song grid.
                let groove = self.clip_groove_plan(clip);
                let notes = daw_core::groove_clip_notes(
                    &midi.notes,
                    clip.duration.ticks(),
                    clip.start.ticks(),
                    groove.as_ref(),
                    pads.as_ref(),
                    &self.project.tempo_map,
                    Some(clip.id),
                );
                let reset_notes: Vec<daw_core::ClipResetNote> = notes
                    .iter()
                    .map(|note| (note.index, note.start, note.end))
                    .collect();
                // Controller lanes play as they are drawn: never swung.
                let clip_channel = midi.midi_channel.filter(|channel| *channel < 16);
                for event in daw_core::clip_controller_events(
                    &midi.controllers,
                    clip.duration.ticks(),
                    false,
                )
                .into_iter()
                .chain(daw_core::clip_reset_events_for_notes(
                    midi,
                    clip.duration.ticks(),
                    &reset_notes,
                    0,
                )) {
                    if let Ok(frame) = self.project.tempo_map.sample_frame_at(
                        MusicalTime::from_ticks(clip.start.ticks().saturating_add(event.tick)),
                        self.sample_rate,
                    ) {
                        events.push((
                            frame,
                            EngineCommand::LiveMidi {
                                node,
                                channel: event.midi_channel.or(clip_channel).unwrap_or(0),
                                message: daw_engine::session::controller_message(
                                    event.target,
                                    event.raw,
                                ),
                            },
                        ));
                    }
                }
                for note in &notes {
                    let frame = |ticks: i64| {
                        self.project
                            .tempo_map
                            .sample_frame_at(
                                MusicalTime::from_ticks(clip.start.ticks().saturating_add(ticks)),
                                self.sample_rate,
                            )
                            .ok()
                    };
                    if let (Some(on), Some(off)) = (frame(note.start), frame(note.end)) {
                        let expression = midi.notes[note.index].expression.as_ref();
                        let channel = match expression {
                            Some(expression) => Some(
                                expression
                                    .channel
                                    .filter(|channel| *channel < 16)
                                    .unwrap_or(0),
                            ),
                            None => midi
                                .midi_channel
                                .filter(|channel| (1..16).contains(channel)),
                        };
                        if let Some(channel) = channel {
                            let on_command = match clip
                                .scale_override
                                .filter(|_| !track.midi_effects.is_empty())
                            {
                                Some(scale) => EngineCommand::MidiFxMemberNoteOn {
                                    node,
                                    channel,
                                    note: note.pitch,
                                    velocity: note.velocity,
                                    scale,
                                },
                                None => EngineCommand::LiveMidi {
                                    node,
                                    channel,
                                    message: daw_engine::live_plugin::LiveMidiMessage::NoteOn(
                                        note.pitch,
                                        note.velocity,
                                    ),
                                },
                            };
                            events.push((on, on_command));
                            events.push((
                                off,
                                EngineCommand::LiveMidi {
                                    node,
                                    channel,
                                    message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(
                                        note.pitch,
                                    ),
                                },
                            ));
                            if let Some(expression) = expression {
                                for (offset, value) in
                                    expression.events(note.end.saturating_sub(note.start))
                                {
                                    use daw_core::model::NoteExpressionKind;
                                    use daw_engine::live_plugin::LiveMidiMessage;
                                    let message = match value {
                                        NoteExpressionKind::Pitch(value) => {
                                            LiveMidiMessage::PitchBend(value)
                                        }
                                        NoteExpressionKind::Pressure(value) => {
                                            LiveMidiMessage::PolyPressure(note.pitch, value)
                                        }
                                        NoteExpressionKind::Timbre(value) => {
                                            LiveMidiMessage::ControlChange(74, value)
                                        }
                                    };
                                    if let Some(at) = frame(note.start.saturating_add(offset)) {
                                        events.push((
                                            at,
                                            EngineCommand::LiveMidi {
                                                node,
                                                channel,
                                                message,
                                            },
                                        ));
                                    }
                                }
                            }
                            continue;
                        }
                        events.push((
                            on,
                            match clip
                                .scale_override
                                .filter(|_| !track.midi_effects.is_empty())
                            {
                                Some(scale) => EngineCommand::MidiFxNoteOn {
                                    node,
                                    note: note.pitch,
                                    velocity: note.velocity,
                                    scale,
                                },
                                None => EngineCommand::NoteOn {
                                    node,
                                    note: note.pitch,
                                    velocity: note.velocity,
                                },
                            },
                        ));
                        events.push((
                            off,
                            EngineCommand::NoteOff {
                                node,
                                note: note.pitch,
                            },
                        ));
                    }
                }
            }
        }
        // NoteOff, then controllers, then NoteOn on a shared frame: a bend
        // or pedal lands before the note it shapes, never stuck/retriggered.
        events.sort_by_key(|(frame, command)| {
            (
                *frame,
                match command {
                    EngineCommand::NoteOff { .. }
                    | EngineCommand::LiveMidi {
                        message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(_),
                        ..
                    } => 0,
                    EngineCommand::NoteOn { .. }
                    | EngineCommand::MidiFxNoteOn { .. }
                    | EngineCommand::MidiFxMemberNoteOn { .. }
                    | EngineCommand::LiveMidi {
                        message: daw_engine::live_plugin::LiveMidiMessage::NoteOn(..),
                        ..
                    } => 2,
                    EngineCommand::LiveMidi {
                        message: daw_engine::live_plugin::LiveMidiMessage::PolyPressure(..),
                        ..
                    } => 3,
                    _ => 1,
                },
            )
        });
        events
    }

    fn start_playback(&mut self) {
        self.start_playback_with_sources(true);
    }

    fn start_playback_with_sources(&mut self, select_first_scene: bool) {
        self.start_playback_with_capture(select_first_scene, None, None);
    }

    fn start_playback_with_capture(
        &mut self,
        select_first_scene: bool,
        capture: Option<TrackCapture>,
        recording: Option<(RecordingPlan, Option<TimedHardwareInput<'_>>)>,
    ) {
        self.start_playback_inner(select_first_scene, capture, recording, false);
    }

    fn start_playback_inner(
        &mut self,
        select_first_scene: bool,
        capture: Option<TrackCapture>,
        recording: Option<(RecordingPlan, Option<TimedHardwareInput<'_>>)>,
        record_performance: bool,
    ) {
        self.pending_empty_lane_seek = None;
        if self.session_performance.is_some() {
            self.error = Some("finish the arrangement recording before starting playback".into());
            return;
        }
        if self.settings.calibration_job.is_some() {
            self.error = Some("finish the latency measurement before playing".into());
            return;
        }
        self.observe_clock_adoption();
        let publication_opening_rate = self.publication_opening_rate.take();
        if let Some(expected) = publication_opening_rate
            && self.sample_rate != expected
        {
            self.publication_opening_aborted = Some(self.sample_rate);
            self.pre_resolved_restart_origin = None;
            self.playing = false;
            return;
        }
        self.clear_publication_failure();
        let timed_recording = recording.is_some();
        let pre_resolved_origin = self.pre_resolved_restart_origin.take();
        if let Some(map) = self.external_clock.applied.take() {
            if !timed_recording && pre_resolved_origin.is_none() {
                let tick = tick_at_project_frame(&map, self.sample_rate, self.playhead_frame);
                self.playhead_frame = self.tick_to_frame(tick);
            }
            self.external_clock.revision = self.external_clock.revision.wrapping_add(1);
        }
        if let Some(origin) = pre_resolved_origin {
            self.playhead_frame = origin.resolve(&self.project.tempo_map, self.sample_rate);
        }
        self.external_clock.pending = None;
        self.live_swap_pending = false;
        self.pending_driver_handover = None;
        self.pending_restart_origin = None;
        self.playback_view = self.view;
        self.midi_reset_routing_preserving_expression();
        self.playback_instance = self.playback_instance.wrapping_add(1);
        let _ = self.park_driver();
        // USB interfaces can share a hardware clock with an already-open
        // microphone. If the input was switched between 44.1/48 kHz while
        // Rusty was open, recompile and resample all cached media at the new
        // rate before starting the next playback stream. Publication applies
        // a rate that was already validated and must not query the server a
        // second time here.
        if publication_opening_rate.is_none()
            && recording.is_none()
            && capture.is_none()
            && self.follows_stream_rate()
            && self.recorder.is_none()
        {
            let rate = self.play_sample_rate();
            if rate != self.sample_rate {
                self.switch_sample_rate(rate);
            }
        }
        self.watchdog_last_callbacks = 0;
        self.watchdog_last_change = Instant::now();
        if select_first_scene && self.view == View::Session && self.session_active.is_empty() {
            for track in &self.project.tracks {
                if let Some(clip) = self
                    .project
                    .session
                    .as_ref()
                    .and_then(|s| s.scenes.first())
                    .and_then(|scene| track.session_slots.get(scene))
                {
                    self.session_active.insert(track.id, clip.id);
                }
            }
        }
        // Recordings and publication have waited for their plug-ins already.
        if publication_opening_rate.is_none()
            && recording.is_none()
            && capture.is_none()
            && !record_performance
            && !self.plugins_ready(StartRequest::Play { view: self.view })
        {
            self.playing = false;
            return;
        }
        let compiled = self.compiled_graph();
        let Some(mut graph) = self.apply_error(compiled) else {
            self.playing = false;
            return;
        };
        // Arrangement notes and automation play from inside the graph.
        self.schedule = self.compiled_arrangement_schedule();
        if self.view == View::Arrangement {
            let schedule = std::mem::take(&mut self.schedule);
            graph.set_sequencer(self.arrangement_sequencer(&schedule));
            self.schedule = schedule;
        }
        let config = self.driver_config();
        let acquired = self.acquire_driver(graph, &config);
        let Some(mut driver) = self.apply_error(acquired) else {
            self.playing = false;
            return;
        };
        if let Some(expected) = publication_opening_rate {
            #[cfg(test)]
            let opened_rate = TEST_FORCED_DRIVER_RATE
                .with(|rate| rate.get())
                .unwrap_or_else(|| driver.info().sample_rate);
            #[cfg(not(test))]
            let opened_rate = driver.info().sample_rate;
            if opened_rate != expected {
                self.publication_opening_aborted = Some(opened_rate);
                self.pre_resolved_restart_origin = None;
                drop(driver);
                self.playing = false;
                return;
            }
        }
        // Validate any shared input-calibration offset against the actual
        // acquired output before releasing the transport or installing the
        // timed gate. A differing channel map with an applicable correction
        // must fail preflight here, not apply one lane's offset to all lanes.
        if let Some((_, Some(input))) = &recording
            && let Err(error) = input.validate_calibration(self, &driver)
        {
            self.error = Some(error);
            self.playing = false;
            return;
        }
        self.rebase_display(self.playhead_frame);
        self.pending_arrangement_seek = None;
        self.rendered_tempo_map = Some(self.playback_tempo_map().clone());
        let loop_pass = recording.as_ref().and_then(|(plan, _)| plan.loop_pass);
        let loop_command = if let Some((start, end)) = loop_pass {
            self.display_loop = Some((start, end));
            EngineCommand::SetArrangementLoop {
                start,
                end,
                enabled: true,
            }
        } else if recording.is_some() || capture.is_some() {
            self.display_loop = None;
            EngineCommand::SetArrangementLoop {
                start: 0,
                end: 0,
                enabled: false,
            }
        } else {
            self.arrangement_loop_command()
        };
        let _ = driver.controller().immediate(loop_command);
        if self.playback_view == View::Arrangement {
            self.arrangement_seek_revision = self.arrangement_seek_revision.wrapping_add(1);
            let _ = driver
                .controller()
                .seek_arrangement(self.playhead_frame, self.arrangement_seek_revision);
            self.pending_arrangement_seek = Some(self.playhead_frame);
        } else {
            let _ = driver.controller().immediate(EngineCommand::Seek {
                project_frame: self.playhead_frame,
            });
        }
        if let Some(capture) = capture
            && driver.controller().start_track_capture(capture).is_err()
        {
            self.error = Some("the audio engine already has a queued take".into());
            self.playing = false;
            return;
        }
        let play = if let Some((plan, clock)) = recording {
            let telemetry = driver.telemetry();
            telemetry.recording_start.store(0, Ordering::Release);
            telemetry.count_in_remaining.store(0, Ordering::Release);
            if let Some(input) = clock {
                let offset = input.gate_offset();
                let _ = input.clock.timed_gate.set(TimedInputGate {
                    telemetry: Arc::clone(telemetry),
                    rate: self.sample_rate,
                    limit: plan.end.map_or(u64::MAX, |end| end - plan.start),
                    offset,
                });
            }
            if plan.session_ticket != 0 {
                EngineCommand::BeginSessionRecording {
                    ticket: plan.session_ticket,
                    start_frame: plan.start,
                    count_in: plan.count_in,
                }
            } else {
                EngineCommand::BeginRecording {
                    start_frame: plan.start,
                    count_in: plan.count_in,
                }
            }
        } else {
            EngineCommand::Play
        };
        if record_performance {
            if !self.prepare_arrangement_performance(&mut driver, true) {
                self.playing = false;
                return;
            }
        } else if driver.controller().immediate(play).is_err() {
            self.error = Some("cannot queue playback on the audio engine".into());
            self.playing = false;
            return;
        }
        self.watchdog_last_callbacks = driver.telemetry().callbacks.load(Ordering::Relaxed);
        self.watchdog_last_change = Instant::now();
        self.driver = Some(driver);
        if self.playback_view == View::Session {
            self.session_uncompiled_clips.clear();
        }
        self.sync_live_midi();
        self.playing = true;
        self.publication_refresh_pending = None;
        self.explicit_restart_destination = None;
        self.sync_clock_outputs(self.play_project_start);
        self.playback_upkeep();
        if !record_performance {
            self.status = self.current_audio_driver().map_or_else(
                || "playing".into(),
                |driver| {
                    let info = driver.info();
                    playback_route_status(&info.backend, info.jack_route.as_ref())
                },
            );
        }
    }

    fn pause_playback(&mut self) {
        self.cancel_plugin_starts("playback was paused while plug-ins started");
        self.pending_empty_lane_seek = None;
        self.pending_driver_handover = None;
        self.pending_restart_origin = None;
        self.cancel_pending_queued_recording(None);
        self.explicit_restart_destination = None;
        self.publication_refresh_pending = None;
        self.publication_rebuild_needed = false;
        if matches!(
            self.deferred_publication_refresh,
            Some(DeferredPublicationRefresh::FullRestart)
        ) {
            self.deferred_publication_refresh = None;
        }
        self.clear_publication_failure();
        self.playback_instance = self.playback_instance.wrapping_add(1);
        if self.playing && self.playback_view == View::Session {
            self.sync_session_active();
        }
        let finishing_audio_take = self.recorder.is_some();
        self.finish_midi_take();
        self.finish_automation_writes();
        self.playing = false;
        if self.recorder.is_some() {
            self.finish_recording();
        }
        let _ = self.park_driver();
        self.midi_reset_routing();
        self.playing = false;
        self.schedule = ArrangementSchedule::default();
        self.status = if finishing_audio_take {
            format!("paused • {}", self.status)
        } else {
            "paused".into()
        };
        if self.session_performance.is_none() {
            self.start_midi_monitor();
        }
    }

    fn stop_playback(&mut self) {
        self.stop_playback_inner(true);
    }

    /// `restart_monitor` is false while a project is being replaced: rebuilding
    /// the outgoing monitor graph could create a media transport that the
    /// replacement then retires without ownership.
    fn stop_playback_inner(&mut self, restart_monitor: bool) {
        self.cancel_plugin_starts(if restart_monitor {
            "playback was stopped while plug-ins started"
        } else {
            "the project changed while plug-ins started"
        });
        self.pending_empty_lane_seek = None;
        self.pending_driver_handover = None;
        self.pending_restart_origin = None;
        self.cancel_pending_queued_recording(None);
        self.explicit_restart_destination = None;
        self.publication_refresh_pending = None;
        self.publication_rebuild_needed = false;
        if matches!(
            self.deferred_publication_refresh,
            Some(DeferredPublicationRefresh::FullRestart)
        ) {
            self.deferred_publication_refresh = None;
        }
        self.clear_publication_failure();
        self.playback_instance = self.playback_instance.wrapping_add(1);
        let finishing_audio_take = self.recorder.is_some();
        self.finish_midi_take();
        self.finish_automation_writes();
        let _ = self.park_driver();
        self.midi_reset_routing();
        self.playing = false;
        if self.recorder.is_some() {
            self.finish_recording();
        }
        self.session_active.clear();
        self.session_meters.clear();
        self.session_uncompiled_clips.clear();
        self.playhead_frame = 0;
        self.schedule = ArrangementSchedule::default();
        self.status = if finishing_audio_take {
            format!("stopped • {}", self.status)
        } else {
            "stopped".into()
        };
        if restart_monitor && self.session_performance.is_none() {
            self.start_midi_monitor();
        }
    }

    /// Apply a project edit to the sound. While the Arrangement plays, the
    /// new graph is swapped in live (short crossfade, transport keeps
    /// running, see `studio_live_edit.rs`); otherwise the stream restarts.
    fn publication_transaction_blocks_restart(&self) -> bool {
        self.publication_rebuild_job.is_some()
            || self.pending_driver_handover.is_some()
            || self.publication_rebuild_needed
            || self.pending_queued_resume.is_some()
            || self.recorder_is_finalizing()
            || self.recorder_has_queued_intent()
    }

    fn restart_for_edit(&mut self) {
        self.clear_publication_failure();
        if self.publication_transaction_blocks_restart() {
            self.deferred_publication_refresh = Some(if self.playing {
                DeferredPublicationRefresh::FullRestart
            } else {
                DeferredPublicationRefresh::Monitor
            });
            return;
        }
        if self.playing && self.recorder.is_none() && self.live_rebuild() {
            return;
        }
        self.restart_stream();
    }

    /// Stop, rebuild and restart playback. Needed when the stream itself
    /// changes (backend, rate) or while recording-related routing changes,
    /// where the take's clock must not be rebased.
    fn restart_stream(&mut self) {
        if self.session_performance.is_some()
            || self.audio_capture_active()
            || self
                .midi_take
                .as_ref()
                .is_some_and(|take| take.timing.is_some())
        {
            self.error = Some("finish recording before restarting the output clock".into());
            return;
        }
        if self.publication_transaction_blocks_restart() {
            self.deferred_publication_refresh = Some(if self.playing {
                DeferredPublicationRefresh::FullRestart
            } else {
                DeferredPublicationRefresh::Monitor
            });
            return;
        }
        self.restart_stream_now();
    }

    /// Rebuild/restart with already prepared publication media or after the
    /// publication queue is idle. Does not schedule another deferred refresh.
    fn restart_stream_now(&mut self) {
        self.restart_stream_now_with_origin(None);
    }

    fn restart_stream_now_with_origin(&mut self, origin: Option<RestartOrigin>) {
        if self.session_performance.is_some()
            || self.audio_capture_active()
            || self
                .midi_take
                .as_ref()
                .is_some_and(|take| take.timing.is_some())
        {
            self.error = Some("finish recording before restarting the output clock".into());
            return;
        }
        if self.playing {
            if let Some(origin) = origin {
                self.playhead_frame = origin.resolve(&self.project.tempo_map, self.sample_rate);
                self.pre_resolved_restart_origin = Some(origin);
                self.explicit_restart_destination = None;
            } else if let Some((frame, revision)) = self.explicit_restart_destination.take()
                && revision == self.transport_context_revision
            {
                self.playhead_frame = frame;
            }
            let visible = self.view;
            self.view = self.playback_view;
            let _ = self.park_driver();
            self.playing = false;
            self.start_playback_with_sources(false);
            self.pre_resolved_restart_origin = None;
            self.view = visible;
            if !self.playing {
                self.publication_refresh_pending = None;
            }
        } else if self.midi_monitor_connections_present()
            || self.any_audio_input_wanted()
            || !self.plugin_editors.is_empty()
        {
            // Stopped with an active monitor or editor: rebuild its graph so
            // insert changes cannot leave windows attached to stale workers.
            let _ = self.park_driver();
            self.start_monitor_driver();
        }
    }

    /// Reconcile deferred live edits once no external clock update is pending.
    fn flush_pending_edits(&mut self, pointer_down: bool) {
        if self.fx_rebuild_pending || self.schedule_refresh_pending {
            self.observe_clock_adoption();
        }
        if self.fx_rebuild_pending && self.external_clock.pending.is_none() && !pointer_down {
            self.fx_rebuild_pending = false;
            self.restart_for_edit();
        }
        if self.schedule_refresh_pending && self.external_clock.pending.is_none() {
            self.schedule_refresh_pending = false;
            self.refresh_arrangement_schedule();
        }
    }

    /// UI-side playback upkeep each frame. Arrangement events play from the
    /// engine's sequencer, so only Session launches need the UI thread.
    fn playback_upkeep(&mut self) {
        self.flush_live_meter();
        self.automation_write_frame();
        self.flush_session_mixer();
        if self.playing && self.playback_view == View::Session {
            self.sync_session_active();
            self.scene_follow_upkeep();
        }
    }

    fn volume_changed(&mut self, _track_id: u64) {
        if self.volume_automation_ownership_changed() {
            self.refresh_arrangement_schedule();
        } else {
            self.update_mixer_faders();
            self.push_mixer_routes();
        }
        self.dirty = true;
    }

    fn volume_automation_ownership_changed(&self) -> bool {
        self.playing
            && self.playback_view == View::Arrangement
            && self.recorder.is_none()
            && self.midi_take.is_none()
            && self.project.tracks.iter().any(|track| {
                if !track.automation.iter().any(|lane| {
                    lane.enabled
                        && !lane.points.is_empty()
                        && lane.target == AutomationTarget::Volume
                }) {
                    return false;
                }
                let nodes = Self::automation_nodes(track);
                !nodes.is_empty()
                    && self.project.track_audible(track)
                        != self.schedule.curves().iter().any(|curve| {
                            curve.param == AutomationParam::Gain && nodes.contains(&curve.node)
                        })
            })
    }

    fn update_mixer_faders(&mut self) {
        if self.defer_session_mixer_update() {
            return;
        }
        if self.driver.is_some() {
            let commands = self.mixer_fader_commands();
            if let Some(driver) = self.driver.as_mut() {
                for command in commands {
                    let _ = driver.controller().immediate(command);
                }
            }
        }
    }

    fn mixer_fader_commands(&self) -> Vec<EngineCommand> {
        let automation: HashMap<(u64, AutomationTarget), f32> = self
            .project
            .tracks
            .iter()
            .flat_map(|track| {
                [AutomationTarget::Volume, AutomationTarget::Pan]
                    .into_iter()
                    .filter_map(|target| {
                        self.automation_value_now(track, target)
                            .map(|value| ((track.id, target), value))
                    })
            })
            .collect();
        let preserve_automation = self.recorder.is_none() && self.midi_take.is_none();
        let mut commands = Vec::new();
        for group in self
            .project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Group | TrackKind::Return))
        {
            let audible = self.project.track_audible(group);
            if let Ok(node) = Self::group_node(group.id) {
                // A playing automation lane owns the parameter it drives.
                let gain = automation
                    .get(&(group.id, AutomationTarget::Volume))
                    .copied();
                let pan = automation.get(&(group.id, AutomationTarget::Pan)).copied();
                if !audible || !preserve_automation || gain.is_none() {
                    commands.push(EngineCommand::RampGain {
                        node,
                        target_gain: if audible {
                            gain.unwrap_or(group.volume)
                        } else {
                            0.0
                        },
                        duration_frames: 128,
                    });
                }
                if !preserve_automation || pan.is_none() {
                    commands.push(EngineCommand::SetPan {
                        node,
                        pan: pan.unwrap_or(group.pan),
                    });
                }
            }
        }
        for track in &self.project.tracks {
            if matches!(track.kind, TrackKind::Group | TrackKind::Return) {
                continue;
            }
            let automated_gain = automation
                .get(&(track.id, AutomationTarget::Volume))
                .copied();
            let automated_pan = automation.get(&(track.id, AutomationTarget::Pan)).copied();
            let audible = self.project.track_audible(track);
            let gain = if audible {
                automated_gain.unwrap_or(track.volume)
            } else {
                0.0
            };
            let pan = automated_pan.unwrap_or(track.pan);
            let session = self.playback_view == View::Session;
            let ids = Self::track_mix_nodes(track, session);
            // An audio track's live input follows the fader while MON is
            // on and ramps to silence when it goes off (no rebuild).
            let monitor = (track.kind == TrackKind::Audio && (session || track.frozen.is_none()))
                .then(|| Self::monitor_node(track.id).ok())
                .flatten()
                .map(|node| {
                    let monitor_gain = if !self.input_monitors.live(track) {
                        0.0
                    } else if Self::audio_uses_insert_bus(track) {
                        1.0
                    } else {
                        gain
                    };
                    let monitor_pan = if Self::audio_uses_insert_bus(track) {
                        0.0
                    } else {
                        pan
                    };
                    (node, monitor_gain, monitor_pan)
                });
            for node in ids {
                if session {
                    commands.push(EngineCommand::SetSessionFaderAudible { node, audible });
                }
                if !audible || !preserve_automation || automated_gain.is_none() {
                    commands.push(EngineCommand::RampGain {
                        node,
                        target_gain: gain,
                        duration_frames: 128,
                    });
                }
                if !preserve_automation || automated_pan.is_none() {
                    commands.push(EngineCommand::SetPan { node, pan });
                }
            }
            if let Some((node, target_gain, pan)) = monitor {
                #[cfg(test)]
                TEST_MONITOR_GAINS.with(|gains| gains.borrow_mut().push((track.id, target_gain)));
                commands.push(EngineCommand::RampGain {
                    node,
                    target_gain,
                    duration_frames: 128,
                });
                commands.push(EngineCommand::SetPan { node, pan });
            }
        }
        commands
    }

    /// Ask each running isolated worker for its opaque native state and store
    /// a validated, size-limited blob in the project. Failure keeps the last
    /// known-good state (or none) and never removes clips or devices.
    /// A swap carrying planned worker adoptions has landed. An adopted
    /// worker's bridge stays alive; a bridge that just died means the engine
    /// could not adopt it (the old graph was already gone, for example after
    /// a failed swap) — schedule one rebuild so the insert respawns instead
    /// of staying dry until the next edit.
    fn verify_live_adoptions(&mut self) {
        self.report_plugin_worker_failures();
        let pending = std::mem::take(&mut self.pending_live_adoptions);
        let mut lost = Vec::new();
        for key in pending {
            match self.live_plugin_runtimes.get(&key) {
                Some(runtime) if !runtime.bridge.is_finished() => {}
                Some(runtime) => lost.push((key, runtime.track, runtime.uid, runtime.rack_uid)),
                None => {}
            }
        }
        if lost.is_empty() {
            return;
        }
        self.plugin_starts
            .kept
            .keep(&self.live_plugin_runtimes, &self.live_plugin_controls);
        for &(key, track, insert, rack_uid) in &lost {
            self.live_plugin_runtimes.remove(&key);
            if let Some(uid) = rack_uid {
                self.error = Some(format!(
                    "Lost rack plug-in {uid} on track {track} during the edit."
                ));
                continue;
            }
            self.live_plugin_errors
                .entry((track, insert))
                .or_insert_with(|| "lost the running plug-in worker during the edit".into());
        }
        self.fx_rebuild_pending = true;
    }

    /// Track one running live worker by its adoption key and record which
    /// key serves the insert for state capture (`keep_control`).
    fn register_live_insert(
        runtimes: &mut HashMap<u64, LivePluginRuntime>,
        controls: &mut HashMap<(u64, u64), u64>,
        track: u64,
        index: usize,
        mut runtime: LivePluginRuntime,
        keep_control: bool,
    ) {
        runtime.track = track;
        runtime.slot = index;
        let (key, uid) = (runtime.adoption_key, runtime.uid);
        runtimes.insert(key, runtime);
        if keep_control {
            controls.insert((track, uid), key);
        }
    }

    /// Offline workers are always fresh, but still need distinct registration
    /// keys so later inserts cannot replace earlier workers before rendering.
    fn prepare_offline_insert(
        insert: &ClapLiveInsert,
        track: u64,
        index: usize,
        node_id: u32,
        instrument: bool,
        rate: u32,
    ) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), PluginActivationFailure>
    {
        let (mut effect, control, mut runtime) = prepare_offline_plugin(insert, rate, instrument)?;
        let key = live_adoption_key(insert, track, index, node_id, instrument, rate);
        effect.set_runtime_key(key);
        runtime.adoption_key = key;
        Ok((effect, control, runtime))
    }

    /// Prepare the realtime effect for one insert, adopting the still-running
    /// worker of an unchanged insert instead of respawning it. `previous`
    /// holds the last compile's runtimes; an adopted entry moves out of it
    /// and the caller re-registers it. With `adopt`, the returned effect is a
    /// placeholder stamped with the adoption key; the live swap moves the
    /// running effect into the new graph. Control thread only.
    #[allow(clippy::too_many_arguments)]
    fn prepare_live_insert(
        warm: &mut PluginStarts,
        previous: &mut HashMap<u64, LivePluginRuntime>,
        insert: &ClapLiveInsert,
        track: u64,
        index: usize,
        node_id: u32,
        instrument: bool,
        rate: u32,
        adopt: bool,
    ) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), PluginActivationFailure>
    {
        let key = live_adoption_key(insert, track, index, node_id, instrument, rate);
        let identity = plugin_identity(insert, track, Some(index), instrument, rate);
        let warm = (warm, track, identity);
        Self::prepare_live_insert_with_key(warm, previous, insert, key, instrument, rate, adopt)
    }

    fn prepare_live_insert_with_key(
        (warm, track, identity): (&mut PluginStarts, u64, u64),
        previous: &mut HashMap<u64, LivePluginRuntime>,
        insert: &ClapLiveInsert,
        key: u64,
        instrument: bool,
        rate: u32,
        adopt: bool,
    ) -> Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), PluginActivationFailure>
    {
        if adopt
            && let Some(runtime) = previous.remove(&key)
            && !runtime.bridge.is_finished()
        {
            let control = runtime.control.clone();
            runtime.continues.replace(insert.state.clone());
            return Ok((
                live_adoption_placeholder(
                    key,
                    insert.uid,
                    control.latency_samples(),
                    runtime.bridge_delay_blocks,
                ),
                control,
                runtime,
            ));
        }
        let started = warm.take(identity, insert).unwrap_or_else(|| {
            prepare_live_plugin_with_transport(
                insert,
                rate,
                instrument,
                false,
                false,
                plugin_limits_on(),
            )
        });
        let (mut effect, control, mut runtime) = started?;
        runtime.identity = identity;
        runtime.continues.replace(insert.state.clone());
        runtime.hand_over(warm.kept.values(track, insert));
        effect.set_runtime_key(key);
        runtime.adoption_key = key;
        Ok((effect, control, runtime))
    }

    fn capture_live_plugin_states(&mut self, track_filter: Option<u64>) {
        if self.driver.is_some() {
            self.capture_running_plugin_states(track_filter);
        }
    }

    fn capture_running_plugin_states(&mut self, track_filter: Option<u64>) {
        let mut warnings = Vec::new();
        let rate = self.sample_rate;
        let callback = self.running_callback();
        for track in &mut self.project.tracks {
            if track_filter.is_some_and(|id| id != track.id) {
                continue;
            }
            warnings.extend(capture_track(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    capture_insert(&mut self.plugin_starts, insert, rate, runtime, callback)
                },
            ));
        }
        if !warnings.is_empty() {
            self.error = Some(warnings.join("; "));
        }
    }

    fn save_project(&mut self, save_as: bool) {
        if self.recorder.is_some() {
            self.error = Some("finish the wav take before saving so its finalized file and clip are included in the project.".into());
            return;
        }
        if self.save_job.is_some() {
            self.status = "still saving…".into();
            return;
        }
        if !save_as
            && self.project_path.is_some()
            && let Some(reason) = &self.read_only
        {
            self.error = Some(format!("{reason} save did not overwrite it."));
            return;
        }
        match &self.project_path {
            Some(path) if !save_as => {
                let path = path.clone();
                self.save_project_to(path, None);
            }
            _ => {
                self.choose_project_to_save(|studio, chosen| match project_folder_target(&chosen) {
                    Ok(path) => studio.ask_to_copy_media(path),
                    Err(error) => studio.error = Some(error),
                })
            }
        }
    }

    /// A first save or Save As asks whether to copy the media. Projects that
    /// use template media always copy it.
    fn ask_to_copy_media(&mut self, path: PathBuf) {
        if let Err(error) = self.ensure_safe_save_target(&path) {
            self.error = Some(error);
        } else if self.must_copy_media(true) {
            self.save_project_to(path, Some(true));
        } else {
            self.open_file_window(
                &[
                    "--list",
                    "--title=save rusty project",
                    "--width=500",
                    "--height=220",
                    "--text=choose how to save referenced media",
                    "--column=media handling",
                    "--print-column=1",
                    "--ok-label=save",
                    "--cancel-label=cancel",
                    COPY_MEDIA_CHOICE,
                    KEEP_EXTERNAL_LINKS_CHOICE,
                ],
                |studio, answer| studio.finish_copy_media_choice(path, answer),
            );
        }
    }

    /// Save to `path`. `copy_media` is the answer for a new location, or None
    /// when saving the current file again. A take or another save may have
    /// started while a file window was open, so both are checked here.
    fn save_project_to(&mut self, path: PathBuf, copy_media: Option<bool>) {
        if self.recorder.is_some() {
            self.error = Some("finish the wav take before saving so its finalized file and clip are included in the project.".into());
            return;
        }
        if self.save_job.is_some() {
            self.status = "still saving…".into();
            return;
        }
        if !crate::is_native_project_path(&path) {
            self.error = Some("save rusty projects with the .rusty extension.".into());
            return;
        }
        if copy_media.is_some()
            && let Err(error) = self.ensure_safe_save_target(&path)
        {
            self.error = Some(error);
            return;
        }
        self.capture_live_plugin_states(None);
        let copy_media = copy_media.unwrap_or(false) || self.must_copy_media(copy_media.is_some());
        self.start_save_with_media(path, copy_media);
    }

    fn open_project(&mut self) {
        if self.new_project_prompt.is_some() || self.project_save_in_progress() {
            return;
        }
        if self.audio_take_active() {
            self.error = Some("finish the active take before opening another project.".into());
            return;
        }
        self.choose_project_to_open(|studio, path| {
            studio.load_project_path(path);
        });
    }

    /// Loading through the File menu and through --project shares one path.
    /// Invalid or missing files leave the current project intact.
    /// Return whether the project opened writable.
    /// Nonfatal repair warnings still go to the footer.
    fn load_project_path(&mut self, path: PathBuf) -> bool {
        self.open_project_for_viewing(path) && self.read_only.is_none()
    }

    /// The recovery dialog must close after a successful read-only open too.
    /// Return whether the project was installed, independently of writability.
    fn open_project_for_viewing(&mut self, path: PathBuf) -> bool {
        if self.new_project_prompt.is_some() || self.project_save_in_progress() {
            return false;
        }
        if self.audio_take_active() {
            self.error = Some("finish the active take before opening another project.".into());
            return false;
        }
        self.midi_close_outputs();
        let (project, read_only, warnings) = match Self::read_project_file(&path) {
            Ok(loaded) => loaded,
            Err(error) => {
                self.status = "operation failed".into();
                self.error = Some(error);
                return false;
            }
        };
        self.cancel_input_calibration();
        // Prepared peaks are necessary for visible waveforms before Play.
        // Missing media keeps its reference and opens the relink window.
        // A damaged manifest must never stop a project from opening.
        let manifest = crate::project_media::read_manifest(&path).unwrap_or_default();
        let mut media = HashMap::new();
        let mut missing = crate::project_media::missing_impulses(&project, &path, &manifest);
        for source in Self::project_audio_sources(&project) {
            let expected = crate::project_media::expected_asset(&manifest, &path, &source);
            match Self::prepare_audio_file(&mut self.media_loader, &source, self.sample_rate) {
                Ok(prepared) => {
                    media.insert(source, prepared);
                }
                Err(reason) if !missing.iter().any(|entry| entry.path == source) => {
                    missing.push(crate::project_media::MissingMedia {
                        path: source,
                        reason,
                        expected,
                    })
                }
                Err(_) => {}
            }
        }
        if !self.install_project(path, project, media, missing) {
            return false;
        }
        self.write_own_lock();
        if let Some(reason) = read_only {
            let mut shown = reason.clone();
            for warning in &warnings {
                shown.push(' ');
                shown.push_str(warning);
            }
            if let Some(notice) = self.plugin_permission_notice() {
                shown.push(' ');
                shown.push_str(&notice);
            }
            self.error = Some(shown);
            self.read_only = Some(reason);
        } else if !warnings.is_empty() {
            let warnings = warnings.join(" ");
            self.error = Some(match self.error.take() {
                Some(error) => format!("{error} {warnings}"),
                None => warnings,
            });
        }
        true
    }

    /// Resolve portable frozen media and the earlier writer's project-prefixed paths.
    pub(crate) fn resolve_relative_frozen_path(directory: &Path, saved: &Path) -> PathBuf {
        let current = directory.join(saved);
        if !matches!(current.try_exists(), Ok(false)) {
            return current;
        }

        // The earlier writer stored <project directory>/media/<name>.wav.
        // Match that directory as a suffix of the project currently being opened.
        let Some(media) = saved.parent().filter(|path| path.ends_with("media")) else {
            return current;
        };
        let Some(prefix) = media.parent().filter(|path| {
            path.components().next().is_some()
                && path
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_)))
                && directory.ends_with(path)
        }) else {
            return current;
        };
        let legacy = directory.join(saved.strip_prefix(prefix).expect("known parent prefix"));
        if let (Ok(root), Ok(resolved)) = (directory.canonicalize(), legacy.canonicalize())
            && resolved.starts_with(root)
        {
            return legacy;
        }
        current
    }

    /// Read, parse and validate a project file without touching the Studio.
    fn read_project_file(path: &Path) -> Result<(Project, Option<String>, Vec<String>), String> {
        if !crate::is_native_project_path(path) {
            return Err("open a rusty project with the .rusty extension.".into());
        }
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let loaded = load_project_bytes(&bytes)?;
        let read_only = loaded.read_only;
        let warnings = loaded.warnings;
        let mut project = loaded.project;
        let project_file =
            std::path::absolute(path).map_err(|error| format!("resolve project path: {error}"))?;
        crate::project_media::resolve_opened_paths(&mut project, &project_file)?;
        project
            .prepare_session()
            .map_err(|error| match project.captured_clip_problem() {
                Some(problem) => format!("invalid session project: {problem}"),
                None => format!("invalid session project: {error}"),
            })?;
        project
            .validate_groups()
            .map_err(|error| format!("invalid project routing: {error}"))?;
        Ok((project, read_only, warnings))
    }

    /// Every audio file a project references, each once.
    fn project_audio_sources(project: &Project) -> Vec<PathBuf> {
        let mut sources = project
            .tracks
            .iter()
            .flat_map(|track| {
                track
                    .all_clips()
                    .chain(track.take_lanes.iter().map(|lane| &lane.take))
            })
            .filter_map(|clip| match &clip.kind {
                ClipKind::Audio(a) => Some(a.source.clone()),
                _ => None,
            })
            .chain(
                project
                    .tracks
                    .iter()
                    .filter_map(|track| track.frozen.as_ref().map(|frozen| frozen.path.clone())),
            )
            .collect::<Vec<_>>();
        sources.sort();
        sources.dedup();
        sources
    }

    /// Make a validated saved project current. `media` holds its decoded
    /// audio at the Studio's sample rate; `missing` lists files that failed
    /// to decode.
    fn install_project(
        &mut self,
        path: PathBuf,
        project: Project,
        media: HashMap<PathBuf, PreparedAudio>,
        missing: Vec<crate::project_media::MissingMedia>,
    ) -> bool {
        self.install_project_at(Some(path), project, media, missing)
    }

    /// Make a validated project current. `path` is None for a new unsaved
    /// project, which keeps no file identity; its autosaves are keyed by the
    /// project name so recovery still works before the first save.
    fn install_project_at(
        &mut self,
        path: Option<PathBuf>,
        project: Project,
        media: HashMap<PathBuf, PreparedAudio>,
        missing: Vec<crate::project_media::MissingMedia>,
    ) -> bool {
        // Replacing a project retires its blocking media transport off the UI
        // thread. Defer the replacement when that bounded ownership is full.
        let transport_permit = if self.media_transport.is_some() {
            match self.media_ownership.try_acquire() {
                Some(permit) => Some(permit),
                None => {
                    self.error = Some(
                        "audio cleanup is still running; wait and retry opening the project."
                            .into(),
                    );
                    return false;
                }
            }
        } else {
            None
        };
        self.error = None;
        // Media copies made for a template instance belong to the project
        // being replaced, not to this one.
        self.discard_template_instance();
        // A crash during an earlier collect leaves owned staging files in this
        // project's media folder; remove them as the project becomes current.
        if let Some(path) = &path {
            let _ = crate::project_media::sweep_orphaned_temporaries(path);
        }
        // A parked graph can keep the old workers alive until the next start.
        for runtime in self.live_plugin_runtimes.values() {
            if matches!(
                runtime.control.editor_state(),
                EditorState::Opening | EditorState::Open
            ) {
                runtime.control.close_editor();
            }
        }
        self.plugin_editors.clear();
        self.last_plugin_touch.clear();
        self.param_search.clear();
        self.stop_playback_inner(false);
        // Controller values belong to the replaced performance; the session
        // MPE opt-in itself remains as the Devices help text says.
        self.midi_mpe_pitch = [8192; 16];
        self.midi_mpe_pressure = [0; 16];
        self.midi_mpe_timbre = [64; 16];
        self.midi_mpe_route = None;
        self.midi_mpe_snapshots.clear();
        self.pending_midi_expression.clear();
        self.midi_routed_node = None;
        self.new_project_prompt = None;
        self.pending_after_save = None;
        self.arrange_gesture = None;
        self.ruler_gesture = None;
        self.loop_drag = None;
        self.punch_drag = None;
        self.clip_drag_preview = None;
        self.clip_drag_origin_x = None;
        self.clip_gesture_snap = None;
        self.clip_resize_drag = None;
        self.clip_resize_preview = None;
        self.queued_arrange_zoom = None;
        // Release can arrive in the replacement project, where a new clip
        // may have the same ID as the one that owned the gesture.
        self.piano_note_drag = None;
        self.piano_lane_gesture = None;
        self.piano_rubber = None;
        self.piano_ghost_tracks = None;
        self.warp_marker_selected = None;
        self.warp_marker_drag = None;
        self.arrangement_plain_press = false;
        self.crossfade_drag = None;
        self.time_selection = None;
        self.pending_arrangement_seek = None;
        self.seek_preview_frame = None;
        self.pending_empty_lane_seek = None;
        self.track_delete = None;
        self.slice_dialog = None;
        self.piano_tool_dialog = None;
        // A finished plug-in render would call add_audio on whatever project
        // is current, so the old job is dropped with its receiver. Its WAV
        // stays in Music/Rusty Plugin Renders; it is never added here.
        self.plugin_job = None;
        self.track_meters.clear();
        self.track_rms_meters.clear();
        self.track_clips.clear();
        self.master_meter_left = EgMeter::default();
        self.master_meter_right = EgMeter::default();
        self.master_clip = false;
        self.scope_samples.clear();
        self.computer_keyboard_release_all();
        // Lane indices and track ids belong to the previous project.
        self.track_rename = None;
        self.marker_rename = None;
        self.automation_armed = false;
        self.automation_gesture = None;
        self.automation_drag = None;
        self.automation_reenable.clear();
        self.automation_selected.clear();
        self.automation_clipboard = None;
        self.audio_health.jack_capture_to_restore.clear();
        self.audio_health.missing_jack_capture = None;
        self.input_probes.clear();
        self.factory.previewer.clear();
        // Publish the replacement generation synchronously so an already-active
        // bounded multi-path classifier aborts stale tails before its next path
        // call, even before the next frame poll. Also disarm a stale hot-swap
        // target because same track/pad IDs may exist in the new project.
        self.publish_os_drop_generation();
        self.library.pad_load.cancel_pending();
        self.library.hot_swap = None;
        self.history = ProjectHistory::new(&project);
        if let Some(job) = &mut self.autosave_job {
            // Let the old write finish without applying it to the new history.
            job.revision = None;
        }
        self.autosaved_revision = self.history.revision();
        self.read_only = None;
        self.last_autosave = Instant::now();
        self.project = project;
        self.project_generation = self.project_generation.wrapping_add(1);
        self.presets.reset_session_state();
        self.mastering = MasteringUi::default();
        self.midi_fx_editor.reset();
        self.plugin_windows.picker = false;
        self.plugin_windows.picker_rack = None;
        self.plugin_windows.pending_insert = None;
        self.plugin_windows.class_choice = None;
        self.plugin_manager.inspect_only = true;
        self.session_input_channels.clear();
        self.auto_inputs.clear();
        self.pending_audio_add = None;
        self.input_monitors.0.clear();
        self.audio_health.loss = None;
        self.hardware_outputs = HardwareOutputRouting::default();
        self.folded_arrangement_groups.clear();
        self.instrument_tones.clear();
        self.clear_instrument_handles();
        self.load_project_soundfonts();
        self.live_plugin_errors.clear();
        self.live_plugin_runtimes.clear();
        self.live_plugin_controls.clear();
        self.plugin_starts.kept.clear();
        self.pending_live_adoptions.clear();
        self.planned_live_adoptions.clear();
        self.media = media;
        self.media_other_rate = None;
        if let Some((_, transport)) = self.media_transport.take()
            && let Err(job) = retire_media_transport(transport, transport_permit)
        {
            self.deferred_retirements.push(job);
        }
        if let Some(job) = self.publication_rebuild_job.take() {
            self.defer_retirement_job(publication_retirement_job(job));
        }
        self.publication_rebuild_needed = false;
        self.deferred_publication_refresh = None;
        self.publication_refresh_pending = None;
        self.prepared_live_media_override = None;
        self.publication_failure = None;
        self.publication_opening_rate = None;
        self.publication_opening_aborted = None;
        self.pending_queued_resume = None;
        self.explicit_restart_destination = None;
        self.pre_resolved_restart_origin = None;
        self.pending_restart_origin = None;
        self.rendered_tempo_map = None;
        self.pending_driver_handover = None;
        self.playback_instance = self.playback_instance.wrapping_add(1);
        self.recording_plan_revision = self.recording_plan_revision.wrapping_add(1);
        self.recording_context_generation = self.recording_context_generation.wrapping_add(1);
        self.session_active.clear();
        self.session_meters.clear();
        self.session_uncompiled_clips.clear();
        self.piano_selected = None;
        self.piano_selection.clear();
        self.piano_selection_clips.clear();
        self.piano_span = None;
        self.piano_insertion = None;
        self.piano_phrase = None;
        self.editor_clipboard_text = None;
        self.piano_keyboard_focus = false;
        self.piano_note_owned = false;
        self.piano_scroll_clip = None;
        self.arrangement_selection.clear();
        self.selected_tracks.clear();
        // Multi-clip destinations refer to tracks in the previous project.
        if self.clip_clipboard.len() > 1 {
            self.clip_clipboard.clear();
        }
        self.clip_delete = None;
        self.project_path = path;
        // Pad and sampler drop hit geometry may be from the previous project.
        self.drum_ui = DrumRackUi::default();
        self.sampler_ui.clear_drop_geometry();
        // stop_playback reset live notes. Discard old strokes without
        // committing them or restarting playback on the new project.
        self.step_ui = StepUi {
            duration: self.step_ui.duration,
            page_bars: self.step_ui.page_bars,
            ..StepUi::default()
        };
        self.next_id = self.project.next_object_id().unwrap();
        self.selected_track = self.project.tracks.first().map(|t| t.id);
        self.selected_clip = self
            .project
            .tracks
            .first()
            .and_then(|t| t.playback_clips(self.view == View::Session).next())
            .map(|c| c.id);
        self.missing_media = missing;
        self.show_missing_media = !self.missing_media.is_empty();
        self.media_search_job = None;
        self.media_search_results.clear();
        if self.missing_media.is_empty() {
            self.status = "project opened • audio waveforms ready".into();
        } else {
            self.error = Some(format!(
                "{} audio file(s) unavailable: {}",
                self.missing_media.len(),
                self.missing_media[0].path.display()
            ));
            self.status = "project opened with missing audio".into();
        }
        if let Some(notice) = self.plugin_permission_notice() {
            self.error = Some(match self.error.take() {
                Some(error) => format!("{error}. {notice}"),
                None => notice,
            });
        }
        self.dirty = false;
        if !self.midi_connections.is_empty() {
            self.start_midi_monitor();
        }
        self.sync_live_midi();
        if let Ok(mut capture) = self.midi_live.capture.lock() {
            capture.history.clear();
        }
        true
    }

    fn selected_clip_pair(&self) -> Option<(&Track, &Clip)> {
        self.project.tracks.iter().find_map(|track| {
            track
                .playback_clips(self.view == View::Session)
                .find(|clip| Some(clip.id) == self.selected_clip)
                .map(|clip| (track, clip))
        })
    }

    fn tick_to_frame(&self, ticks: i64) -> u64 {
        self.project
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(ticks.max(0)), self.sample_rate)
            .unwrap_or(0)
    }

    fn max_project_seconds(&self) -> f64 {
        self.project
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .map(|clip| {
                self.tick_to_frame(clip.start.ticks().saturating_add(clip.duration.ticks())) as f64
                    / self.sample_rate as f64
            })
            .fold(0.0, f64::max)
    }

    fn time_display(&self) -> String {
        let seconds = self.playhead_frame as f64 / self.sample_rate as f64;
        let mins = (seconds / 60.0) as u64;
        format!("{mins:02}:{:05.2}", seconds % 60.0)
    }
}

impl Studio {}

// Tall enough that a device face, a full mixer strip and a dozen piano
// keys fit without scrolling at the default 1540 x 940 window.
const DETAIL_DEFAULT_HEIGHT: f32 = 420.0;
const DETAIL_MIN_HEIGHT: f32 = 110.0;

/// Tallest the bottom editor may be while leaving the arrangement usable.
fn detail_max_height(window_height: f32) -> f32 {
    (window_height - 180.0).max(DETAIL_MIN_HEIGHT)
}

/// Keep a user-chosen editor height in range. Any value inside the range is
/// kept exactly: the panel never snaps back to a content-derived size.
fn clamp_detail_height(height: f32, max_height: f32) -> f32 {
    if !height.is_finite() {
        return DETAIL_DEFAULT_HEIGHT.min(max_height);
    }
    height.clamp(DETAIL_MIN_HEIGHT, max_height.max(DETAIL_MIN_HEIGHT))
}

impl Studio {
    fn on_detail_changed(&mut self, previous: Detail) {
        if self.detail != previous {
            self.focus_detail();
        }
    }

    fn focus_detail(&mut self) {
        match self.detail {
            Detail::Channel | Detail::Mixer => {
                self.edit_focus = EditFocus::Channel;
                self.piano_note_owned = false;
                self.piano_keyboard_focus = false;
                self.automation_selected.clear();
            }
            Detail::Clip | Detail::DrumSequencer => {
                self.edit_focus = EditFocus::Clips;
                self.piano_note_owned = self.midi_detail_open();
                self.piano_keyboard_focus = self.piano_note_owned;
            }
        }
    }

    fn select_detail_tab(&mut self, tab: Detail, remember_view: bool) {
        let was_shown = self.displayed_detail();
        self.detail = tab;
        if matches!(tab, Detail::Clip | Detail::DrumSequencer)
            && let DrumEntry::Ready { clip, .. } = self.drum_entry()
        {
            let steps = tab == Detail::DrumSequencer;
            // Keep the clip's stored preference when cycling tabs or returning
            // from Channel or Mixer. A direct switch between the two musical
            // editors is the existing per-clip view setting.
            if remember_view
                && !(self.view == View::Session && self.show_clip_envelopes)
                && matches!(was_shown, Detail::Clip | Detail::DrumSequencer)
                && was_shown != tab
            {
                self.set_clip_step_view(clip, steps);
            }
            self.step_ui.editor_choice = Some((clip, steps));
            if steps {
                self.show_clip_envelopes = false;
            }
            self.detail = Detail::Clip;
        }
        self.focus_detail();
    }

    fn displayed_detail(&self) -> Detail {
        if self.detail == Detail::Clip && self.clip_detail_shows_steps() {
            Detail::DrumSequencer
        } else {
            self.detail
        }
    }

    fn detail_panel(&mut self, ctx: &egui::Context) {
        if self
            .step_ui
            .editor_choice
            .is_some_and(|(clip, _)| Some(clip) != self.selected_clip)
        {
            self.step_ui.editor_choice = None;
        }
        // The panel height is owned by Rusty, not inferred by egui from the
        // content. Large editors (the audio waveform, the FX chain) used to
        // push the panel back to about a third of the window after every
        // drag; now the content is clipped to the height the user chose.
        let max_height = detail_max_height(ctx.available_rect().height());
        self.detail_height = clamp_detail_height(self.detail_height, max_height);
        egui::TopBottomPanel::bottom("detail_editor")
            .resizable(false)
            .exact_height(self.detail_height)
            .show(ctx, |ui| {
                self.detail_rect = ui.max_rect();
                help_region(ui, ui.max_rect(), match self.detail {
                    Detail::Clip => "EDITOR",
                    Detail::DrumSequencer => "DRUM SEQUENCER",
                    Detail::Channel => "CHANNEL",
                    Detail::Mixer => "MIXER",
                });
                let (grip, grip_response) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 7.0), Sense::click_and_drag());
                let grip_response = grip_response
                    .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                    .help("EDITOR SIZE", "drag to resize the panel. double-click resets.");
                ui.painter().hline(
                    (grip.center().x - 18.0)..=(grip.center().x + 18.0), grip.center().y,
                    Stroke::new(2.0_f32, if grip_response.hovered() || grip_response.dragged() {
                        EG_EMBER
                    } else { EG_LINE2 }));
                if grip_response.double_clicked() {
                    self.detail_height = DETAIL_DEFAULT_HEIGHT.min(max_height);
                } else if grip_response.dragged() {
                    self.detail_height = clamp_detail_height(
                        self.detail_height - grip_response.drag_delta().y, max_height);
                    ui.ctx().request_repaint();
                }
                let mut current_tab = self.displayed_detail();
                egui::ScrollArea::horizontal()
                    .id_salt("detail-tabs")
                    .scroll_source(CHANNEL_SCROLL_SOURCE)
                    .auto_shrink([false, true])
                    .show(ui, |ui| ui.horizontal(|ui| {
                        for (tab, text, help) in [
                            (Detail::Clip, "PIANO ROLL / CLIP", "edit the selected clip's notes or audio."),
                            (Detail::DrumSequencer, "DRUM SEQUENCER", "open a drum clip in the step grid."),
                            (Detail::Channel, "CHANNEL", "see the track's instrument or input and its effects in signal order."),
                            (Detail::Mixer, "MIXER", "faders, pan, mute and solo for every track."),
                        ] {
                            let key = eg_tab(ui, &mut current_tab, tab, eg_legend(text));
                            if key.gained_focus() {
                                key.scroll_to_me(None);
                            }
                            if key.help(text, help).clicked() {
                                self.select_detail_tab(tab, true);
                            }
                        }
                        match self.displayed_detail() {
                            Detail::Channel => {
                                ui.separator();
                                self.device_track_selector(ui);
                            }
                            Detail::Clip | Detail::DrumSequencer => {
                                if let Some((track, _)) = self.selected_clip_pair() {
                                    ui.separator();
                                    ui.label(&track.name)
                                        .help("CLIP TRACK", "the track that holds the clip being edited.");
                                    if self.view == View::Session && self.detail == Detail::Clip
                                        && ui.selectable_label(self.show_clip_envelopes, "envelopes")
                                            .help("envelopes", "edit the selected slot's looping automation.").clicked()
                                    {
                                        self.show_clip_envelopes = !self.show_clip_envelopes;
                                    }
                                }
                            }
                            Detail::Mixer => {}
                        }
                    }));
                ui.separator();
                match self.displayed_detail() {
                    Detail::Mixer => {
                        self.mixer_editor(ui);
                        return;
                    }
                    Detail::Channel => {
                        self.channel_panel(ui);
                        return;
                    }
                    Detail::DrumSequencer => {
                        self.drum_sequencer(ui);
                        return;
                    }
                    Detail::Clip => {}
                }
                let selection = self.selected_clip_pair().map(|(track, clip)| (
                    track.id, track.name.clone(), clip.clone(), track.frozen.is_some()
                ));
                let protected_notes = self.piano_selection_has_captured();
                match selection {
                    Some((track_id, _, clip, _)) if self.view == View::Session && self.show_clip_envelopes => {
                        self.session_envelope_editor(ui, track_id, &clip);
                    }
                    Some((_, _, clip, frozen)) if self.view == View::Arrangement
                        && (frozen || (matches!(clip.kind, ClipKind::Midi(_))
                            && self.selected_arrangement_clips().any(|(track, clip)| {
                                track.frozen.is_some() && matches!(clip.kind, ClipKind::Midi(_))
                            }))) =>
                    {
                        ui.label("unfreeze the track to edit its arrangement clips.");
                    }
                    Some((_, _, clip, _)) if matches!(clip.kind, ClipKind::Midi(_))
                        && protected_notes =>
                    {
                        ui.label(
                            "recorded session clips can't be edited yet. delete the clip and record the performance again.",
                        );
                    }
                    Some((_, _, clip, _)) if matches!(clip.kind, ClipKind::Midi(_)) => {
                        self.piano_editor(ui, &clip);
                    }
                    Some((track_id, name, clip @ Clip {
                        kind: ClipKind::Audio(_), ..
                    }, _)) => {
                        self.audio_detail_editor(ui, track_id, &name, &clip);
                    }
                    _ => {
                        let empty_audio = self.selected_track.and_then(|id| {
                            self.project.tracks.iter()
                                .find(|track| track.id == id && track.kind == TrackKind::Audio)
                        });
                        if let Some(track) = empty_audio {
                            let id = track.id;
                            ui.vertical_centered(|ui| {
                                ui.label(egui::RichText::new("empty audio track")
                                    .font(eg_display(EG_DISPLAY_MIN_DOT_SIZE)));
                                ui.label("pick this track's input, arm it to record, press mon to hear it, or import audio.");
                                ui.horizontal(|ui| {
                                    ui.add_space((ui.available_width() / 2.0 - 40.0).max(0.0));
                                    ui.label(egui::RichText::new("INPUT").size(10.0).color(STUDIO_DIM));
                                    self.track_input_dropdown(ui, id);
                                });
                                if ui.button("import wav, flac or mp3…")
                                    .help("IMPORT", "add an audio file to this track.").clicked() {
                                    self.choose_audio_file(move |studio, path| studio.session_append_audio(id, path));
                                }
                                let (label, help, enabled) = self.empty_audio_track_record_control(id);
                                if ui.add_enabled(enabled, egui::Button::new(label))
                                    .help("RECORD", help).clicked() {
                                    self.record_empty_audio_track_action(id);
                                }
                            });
                        } else {
                            ui.centered_and_justified(|ui| {
                                ui.label("select a clip, or import wav / flac / mp3 / ogg to get started.");
                            });
                        }
                    }
                }
            });
    }

    fn device_editor(&mut self, ui: &mut egui::Ui) {
        self.device_editor_compact(ui);
    }

    fn footer(&mut self, ctx: &egui::Context) {
        self.status_bar(ctx);
        self.loss_notice_panel(ctx);
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                self.audio_health_footer(ui);
                if self.file_window.is_some() {
                    ui.label(FILE_WINDOW_OPEN);
                }
                if let Some(error) = self.error.as_ref().filter(|_| !self.loss_notice_covers_error()) {
                    ui.colored_label(Color32::from_rgb(255, 149, 141), format!("⚠ {error}"));
                } else if self.file_window.is_none() {
                    ui.label(egui::RichText::new(&self.status).weak());
                }
                ui.separator();
                if let Some(driver) = &self.driver {
                    ui.small(format!(
                        "{} • {} Hz • {}",
                        driver.info().backend,
                        driver.info().sample_rate,
                        driver.info().device
                    ));
                    let telem = driver.telemetry();
                    ui.small(format!(
                        "audio callbacks: {}",
                        telem.callbacks.load(Ordering::Relaxed)
                    ));
                } else {
                    ui.weak("audio engine idle");
                }
                ui.separator();
                ui.small("F1 / ctrl+/ search settings · F3 devices · tab switches view")
                    .help("SHORTCUTS", "space plays or stops. shift+tab switches the editor. ctrl+c and ctrl+v copy and paste clips. s splits and del removes the selected clip. q toggles snap; right-click the timeline for grid spacing. arrows move the selected clip on the grid (shift: a bar; up/down: next track), or seek by bar with nothing selected. ctrl+z and ctrl+y undo and redo.");
            });
        });
    }
}

impl Studio {
    fn editor_shortcuts(&mut self, ctx: &egui::Context) {
        if self.new_project_prompt.is_some() {
            return;
        }
        // Note IDs contain vector indices. A cut, paste or history step must
        // never change the owner of the handle under a held pointer.
        if self.piano_note_drag.is_some() {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.piano_note_drag = None;
                ctx.stop_dragging();
                self.status = "note edit canceled".into();
            }
            return;
        }
        let shortcuts = ctx.input(|input| {
            (
                input.key_pressed(egui::Key::Space),
                input.key_pressed(egui::Key::Tab),
                input.modifiers.shift,
                input.modifiers.command,
                input.key_pressed(egui::Key::S),
                input.key_pressed(egui::Key::O),
                input.key_pressed(egui::Key::F),
            )
        });
        let library_preview =
            shortcuts.0 && !ctx.wants_keyboard_input() && self.library_space_preview(ctx);
        let piano_shortcut = self.handle_piano_shortcut(ctx);
        let clipboard = self.handle_editor_clipboard_shortcut(ctx);
        if let Some(text) = self.editor_clipboard_text.take() {
            // egui-winit only forwards Paste when the system clipboard is
            // non-empty, so a note or clip copy leaves a short description there.
            ctx.copy_text(text);
        }
        let tool_modal = self.piano_tool_dialog.is_some();
        // Ctrl+N works in every editor mode, including the computer MIDI
        // keyboard, but never steals the key from a text field or a modal.
        let command_n = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::N));
        if command_n && !tool_modal && !ctx.wants_keyboard_input() {
            self.new_project_request(NewProjectTarget::Blank);
            return;
        }
        let command_z = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z));
        let command_y = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Y));
        if !tool_modal && !ctx.wants_keyboard_input() && (command_z || command_y) {
            let redo = (command_z && shortcuts.2) || command_y;
            self.history_step(redo);
        }
        // Arrangement/editor keyboard map. Plain letters are ignored while a
        // text field or search box owns the keyboard.
        let keys = ctx.input(|input| {
            let command = input.modifiers.command;
            (
                command,
                input.modifiers.shift,
                input.key_pressed(egui::Key::D),
                input.key_pressed(egui::Key::S),
                input.key_pressed(egui::Key::Q),
                input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace),
                input.key_pressed(egui::Key::Plus)
                    || (command && input.key_pressed(egui::Key::Equals)),
                input.key_pressed(egui::Key::Minus),
                input.key_pressed(egui::Key::Num0),
                input.key_pressed(egui::Key::Home),
                input.key_pressed(egui::Key::ArrowLeft),
                input.key_pressed(egui::Key::ArrowRight),
                input.key_pressed(egui::Key::L),
                input.key_pressed(egui::Key::ArrowUp),
                input.key_pressed(egui::Key::ArrowDown),
                input.key_pressed(egui::Key::R),
                input.key_pressed(egui::Key::M),
                input.key_pressed(egui::Key::Comma),
                input.key_pressed(egui::Key::Period),
                input.key_pressed(egui::Key::Z),
            )
        });
        if !tool_modal && !ctx.wants_keyboard_input() {
            self.handle_midi_capture_shortcut(ctx);
        }
        if !piano_shortcut && !clipboard && !tool_modal && !ctx.wants_keyboard_input() {
            let (
                command,
                shift,
                key_d,
                key_s,
                key_q,
                key_delete,
                key_zoom_in,
                key_zoom_out,
                key_zoom_reset,
                key_home,
                key_left,
                key_right,
                key_l,
                key_up,
                key_down,
                key_r,
                key_m,
                key_comma,
                key_period,
                key_z,
            ) = keys;
            // The drum pad grid owns its audition letters when focused.
            let audition_focus = self.drum_ui.keyboard_focus && !self.computer_keyboard;
            let midi_owns_keys = self.midi_detail_has_keys(ctx);
            let steps_own_keys = midi_owns_keys && self.displayed_detail() == Detail::DrumSequencer;
            let window_open = self.settings.open || self.show_devices;
            if command {
                if key_d && !midi_owns_keys && !window_open {
                    self.edit_shortcut(false, false, false, true);
                }
                // Ctrl+Up / Ctrl+Down repitch the selected audio clips by a
                // semitone, Ctrl+Shift by an octave.
                if !steps_own_keys
                    && (key_up || key_down)
                    && !self.selected_audio_clips().is_empty()
                {
                    let step = if shift { 12.0 } else { 1.0 };
                    self.nudge_selected_pitch(if key_up { step } else { -step });
                }
                if key_zoom_in || key_zoom_out {
                    let pointer = ctx.input(|input| input.pointer.latest_pos());
                    self.request_keyboard_zoom(pointer, key_zoom_in);
                    ctx.request_repaint();
                }
                if key_zoom_reset {
                    let pointer = ctx.input(|input| input.pointer.latest_pos());
                    self.reset_zoom(self.zoom_target_at(pointer));
                }
            } else {
                if key_delete && !midi_owns_keys {
                    self.delete_edit_selection();
                }
                if key_s
                    && !steps_own_keys
                    && self.view == View::Arrangement
                    && !window_open
                    && !audition_focus
                    && !self.computer_keyboard_owns_key(egui::Key::S)
                {
                    self.split_selected_clip();
                }
                if key_q && !audition_focus && !self.computer_keyboard_owns_key(egui::Key::Q) {
                    self.snap = !self.snap;
                }
                // R reverses the selected audio clips (R is a note while the
                // instrument rack's typing keyboard is live, see `L` below).
                let typing_rack = self.show_devices
                    && matches!(self.device_tab, DeviceTab::Instrument | DeviceTab::Native);
                if key_r
                    && !steps_own_keys
                    && !typing_rack
                    && !self.computer_keyboard_owns_key(egui::Key::R)
                {
                    let clips = self.selected_audio_clips();
                    if !clips.is_empty() {
                        self.toggle_reverse(&clips);
                    }
                }
                // L is a note while the instrument rack's typing keyboard is live.
                let typing_keyboard = self.show_devices
                    && matches!(self.device_tab, DeviceTab::Instrument | DeviceTab::Native);
                if key_l
                    && self.view == View::Arrangement
                    && !typing_keyboard
                    && !self.computer_keyboard_owns_key(egui::Key::L)
                {
                    self.toggle_arrangement_loop();
                }
                if key_m
                    && self.view == View::Arrangement
                    && !typing_keyboard
                    && !self.computer_keyboard_owns_key(egui::Key::M)
                {
                    self.add_marker_at_playhead();
                }
                if (key_comma || key_period)
                    && !typing_keyboard
                    && !self.computer_keyboard_owns_key(if key_comma {
                        egui::Key::Comma
                    } else {
                        egui::Key::Period
                    })
                {
                    self.step_marker(if key_comma { -1 } else { 1 });
                }
                if key_z
                    && self.view == View::Arrangement
                    && !typing_keyboard
                    && !audition_focus
                    && !self.computer_keyboard_owns_key(egui::Key::Z)
                {
                    if shift {
                        self.zoom_to_arrangement_selection();
                    } else {
                        self.zoom_to_fit_arrangement();
                    }
                    ctx.request_repaint();
                }
                if key_home {
                    self.seek_to_frame(0);
                }
                // Arrows move the selected clips on the grid; with no clip
                // selected they keep seeking the playhead.
                if !steps_own_keys {
                    let moved_clip = if key_left || key_right {
                        self.nudge_selected_clips(if key_left { -1 } else { 1 }, shift)
                    } else if key_up || key_down {
                        self.move_selected_clips_vertically(if key_up { -1 } else { 1 })
                    } else {
                        false
                    };
                    if (key_left || key_right) && !moved_clip {
                        let target = self.playhead_step_tick(if key_left { -1 } else { 1 }, shift);
                        let frame = self.tick_to_frame(target);
                        self.seek_to_frame(frame);
                    }
                }
            }
        }
        if shortcuts.3 && shortcuts.4 {
            self.save_project(false);
        }
        if shortcuts.3 && shortcuts.5 {
            self.open_project();
        }
        if shortcuts.3 && shortcuts.6 {
            ctx.memory_mut(|m| m.request_focus(egui::Id::new("source_search")));
        }
        if !tool_modal && shortcuts.1 && !ctx.wants_keyboard_input() {
            if shortcuts.2 {
                let next = match self.displayed_detail() {
                    Detail::Clip => Detail::DrumSequencer,
                    Detail::DrumSequencer => Detail::Channel,
                    Detail::Channel => Detail::Mixer,
                    Detail::Mixer => Detail::Clip,
                };
                self.select_detail_tab(next, false);
            } else {
                let next = if self.view == View::Arrangement {
                    View::Session
                } else {
                    View::Arrangement
                };
                self.change_view(next);
            }
        }
        if !tool_modal && shortcuts.0 && !library_preview && !ctx.wants_keyboard_input() {
            if self.playing {
                self.stop_playback();
            } else {
                self.start_playback();
            }
        }
    }
}

impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // winit 0.30 reports DroppedFile(path) without a release point, and
        // neither same-frame motion nor a later XQueryPointer sample is
        // ordered with that drop. Only the drag's own messages are.
        let dragging = ctx.input(|input| {
            !input.raw.hovered_files.is_empty() || !input.raw.dropped_files.is_empty()
        });
        let at = dragging.then(|| crate::file_drag::position(ctx)).flatten();
        self.update_with_drop_release(ctx, at);
    }
}

impl Studio {
    fn update_with_drop_release(&mut self, ctx: &egui::Context, release: Option<Pos2>) {
        self.midi_fx_editor.preview_visible = false;
        self.poll_input_calibration(ctx);
        if cfg!(not(test)) {
            self.warm_output_once();
        }
        self.collect_retired_graphs();
        flush_pending_media_retirements();
        self.poll_audio_health(ctx);
        self.settings_shortcuts(ctx);
        self.midi_learn_shortcut(ctx);
        self.meters_need_repaint = false;
        self.update_track_meters(ctx.input(|input| input.stable_dt).min(0.1));
        if self.meters_need_repaint {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        self.push_master_monitor();
        // Apply queued hardware Record commands before any New/Discard guard.
        self.poll_midi_events();
        self.finish_mapped_controls();
        self.editor_shortcuts(ctx);
        self.computer_keyboard(ctx);

        let dropped = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect::<Vec<_>>()
        });
        if !dropped.is_empty() {
            // Route the whole desktop batch through the bounded classifier so
            // stalled mount metadata never blocks the UI frame, while keeping
            // MIDI, audio, sampler/pad and folder/library destination rules.
            self.handle_os_drop_at(ctx, dropped, release);
        }
        self.paint_file_drag(ctx, release);
        self.sampler_ui.clear_drop_geometry();
        self.poll_native_samples(ctx);
        self.poll_sampler_swap(ctx);
        self.poll_factory(ctx);
        self.factory_credits_window(ctx);
        self.poll_plugin_job();
        self.poll_plugin_scan();
        self.poll_boot_catalogs(ctx);
        self.update_plugin_manager(ctx);
        self.poll_arrangement_export();
        self.arrangement_export_window(ctx);
        self.poll_track_print();
        self.poll_autosave(ctx);
        self.recover_window(ctx);
        self.sessions_window(ctx);
        self.template_window(ctx);
        self.new_project_window(ctx);
        self.history_panel(ctx);
        self.mastering_windows(ctx);
        self.missing_media_window(ctx);
        self.computer_keyboard_input(ctx);
        self.midi_mappings_window(ctx);
        self.poll_session_recording();
        self.poll_performance_scene();
        self.poll_arrangement_performance();
        if self
            .midi_take
            .as_ref()
            .and_then(|take| take.timing)
            .and_then(|plan| plan.end)
            .is_some_and(|end| {
                !self.waiting_for_record_start() && self.midi_transport_frame() >= end
            })
        {
            let slot_take = self.session_record_target.is_some();
            self.finish_midi_take();
            if !slot_take {
                self.restart_for_edit();
            }
        }
        self.poll_soundfont_loads();
        self.poll_impulse_load(ctx);
        for handle in self.soundfont_handles.values_mut() {
            handle.reclaim_retired();
        }
        if !self.soundfont_loads.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        self.poll_track_input(ctx);
        if self.recorder.is_some() {
            self.poll_recording_input();
        }
        self.poll_publication_live_rebuild();
        self.poll_plugin_starts(ctx);
        self.flush_pending_edits(ctx.input(|i| i.pointer.any_down()));
        if self.soundfont_rebuild_pending
            && self.recorder.is_none()
            && self.midi_take.is_none()
            && !ctx.input(|i| i.pointer.any_down())
        {
            self.soundfont_rebuild_pending = false;
            if !self.playing && self.driver.is_some() {
                let _ = self.park_driver();
                self.start_monitor_driver();
            } else {
                self.restart_for_edit();
            }
        }
        if !self.midi_connections.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        if self.plugin_scan_job.is_some()
            || self.plugin_job.is_some()
            || self.export_job.is_some()
            || self.track_print_job.is_some()
            || self.recorder.is_some()
            || self.session_performance.is_some()
            || self.publication_rebuild_job.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.recorder_is_finalizing() || self.publication_rebuild_job.is_some() {
            // Both finish within a moment, and a queued take waits for them.
            ctx.request_repaint_after(Duration::from_millis(8));
        }

        if self.playing {
            let mut stalled = false;
            let mut verify_adoptions = false;
            if let Some(driver) = &self.driver {
                let telemetry = driver.telemetry();
                let callbacks = telemetry.callbacks.load(Ordering::Relaxed);
                if callbacks != self.watchdog_last_callbacks {
                    self.watchdog_last_callbacks = callbacks;
                    self.watchdog_last_change = Instant::now();
                } else if self.watchdog_last_change.elapsed() >= Duration::from_secs(2) {
                    stalled = true;
                }
                let delay_us = telemetry
                    .predicted_playback_delay_us
                    .load(Ordering::Relaxed);
                let seek_rendered = telemetry.arrangement_seek_revision.load(Ordering::Acquire)
                    == self.arrangement_seek_revision;
                if seek_rendered && self.live_swap_pending {
                    // The live swap was adopted: the engine rebased its
                    // timeline at the swap point (and chased there).
                    self.live_swap_pending = false;
                    let frame = telemetry.live_swap_frame.load(Ordering::Relaxed);
                    self.play_project_start = frame;
                    self.display_loop = self.playback_loop_frames();
                    verify_adoptions = true;
                }
                if self.playback_view != View::Arrangement || seek_rendered {
                    self.pending_arrangement_seek = None;
                    if self.playback_view == View::Arrangement {
                        // Display on the unwrapped clock, then fold it back
                        // into the loop bracket, so the delay compensation
                        // never shows the playhead before the loop start.
                        let timeline = Self::displayed_playhead_frame(
                            telemetry.timeline_frame.load(Ordering::Relaxed),
                            delay_us,
                            self.sample_rate,
                        )
                        .max(self.play_project_start);
                        self.playhead_frame = Self::fold_timeline(
                            timeline,
                            self.play_project_start,
                            self.display_loop,
                        );
                    } else {
                        self.playhead_frame = Self::displayed_playhead_frame(
                            telemetry.project_frame.load(Ordering::Relaxed),
                            delay_us,
                            self.sample_rate,
                        );
                    }
                }
            }
            if verify_adoptions {
                self.verify_live_adoptions();
            }
            if stalled && self.recorder.is_some() {
                // The playback clock is part of the take alignment contract.
                // A dead output stream cannot support a valid continuing take:
                // stop capture promptly and preserve the already written WAV.
                self.drop_all_drivers();
                self.playing = false;
                self.playback_instance = self.playback_instance.wrapping_add(1);
                self.publication_refresh_pending = None;
                self.publication_rebuild_needed = false;
                if matches!(
                    self.deferred_publication_refresh,
                    Some(DeferredPublicationRefresh::FullRestart)
                ) {
                    self.deferred_publication_refresh = None;
                }
                self.finish_recording();
                let writer_error = self.error.take();
                self.error = Some(format!(
                    "output clock stalled during recording; capture stopped to prevent a misaligned take. save the recovered clip if present.{}",
                    writer_error.map_or(String::new(), |error| format!(" writer status: {error}"))
                ));
                self.status = "recording stopped: output clock lost".into();
            } else if stalled {
                // A rate chosen in Settings is kept; only AUTO follows the server.
                let had_session_take = self.session_performance.is_some();
                let pulse_auto = self.backend == Backend::PulseAudio
                    && self.recorder.is_none()
                    && self.settings.preferred_sample_rate.is_none();
                let (rate_changed, finalized_session_take) = if pulse_auto {
                    self.restart_after_pulse_auto_stall(
                        |_| Self::negotiate_sample_rate(),
                        |studio| studio.restart_for_edit(),
                    )
                } else {
                    (false, false)
                };
                if !rate_changed {
                    if !finalized_session_take {
                        self.drop_all_drivers();
                    }
                    self.playing = false;
                    self.playback_instance = self.playback_instance.wrapping_add(1);
                    self.publication_refresh_pending = None;
                    self.publication_rebuild_needed = false;
                    if matches!(
                        self.deferred_publication_refresh,
                        Some(DeferredPublicationRefresh::FullRestart)
                    ) {
                        self.deferred_publication_refresh = None;
                    }
                    let take_outcome = if had_session_take {
                        self.error.take().unwrap_or_else(|| self.status.clone())
                    } else {
                        String::new()
                    };
                    let detail = if had_session_take {
                        format!(" {take_outcome}")
                    } else {
                        " the project was not modified.".into()
                    };
                    self.error = Some(format!(
                        "playback stream stalled at {} Hz. check the interface clock and pulseaudio output.{detail}",
                        self.sample_rate,
                    ));
                    self.status = "audio device stopped delivering buffers".into();
                }
            } else {
                self.playback_upkeep();
            }
            ctx.request_repaint_after(Duration::from_millis(32));
        }

        self.poll_native_plugin_edits();
        self.sync_plugin_editors();
        self.begin_hover_help(ctx);
        self.studio_transport(ctx);
        self.footer(ctx);
        // Side panel first, so the browser spans both the arrangement and
        // editor instead of being clipped above the detail panel.
        self.studio_browser(ctx);
        self.detail_panel(ctx);
        if self.session_mixer_pending && self.driver.is_some() {
            self.flush_session_mixer();
            if self.session_mixer_pending {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        paint_library_drag_ghost(ctx);
        self.draw_rename_window(ctx);
        self.draw_marker_rename_window(ctx);
        self.draw_delete_window(ctx);
        self.draw_clip_delete_window(ctx);
        self.draw_slice_dialog(ctx);
        self.draw_piano_tool_dialog(ctx);
        self.draw_preset_save_dialog(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            help_region(
                ui,
                ui.max_rect(),
                if self.view == View::Arrangement {
                    "ARRANGEMENT"
                } else {
                    "SESSION"
                },
            );
            ui.horizontal(|ui| {
                eg_heading(
                    ui,
                    if self.view == View::Arrangement {
                        "ARRANGEMENT"
                    } else {
                        "SESSION"
                    },
                    eg_display(15.0),
                    EG_PHOSPHOR,
                );
                ui.label(
                    egui::RichText::new(if self.view == View::Arrangement {
                        "A · TIMELINE"
                    } else {
                        "S · PERFORMANCE"
                    })
                    .font(eg_mono(9.0))
                    .color(EG_ASH),
                );
            });
            ui.add_space(2.0);
            match self.view {
                View::Arrangement => self.studio_arrangement(ui),
                View::Session => self.studio_session(ui),
            }
        });
        if self.show_devices {
            let mut open = true;
            eg_window("devices & plug-ins")
                .id(egui::Id::new("studio_devices_window"))
                .default_width(720.0)
                .default_height(450.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    help_region(ui, ui.max_rect(), "DEVICES");
                    self.device_editor(ui);
                });
            if !open {
                self.show_devices = false;
            }
        }
        self.plugin_windows_ui(ctx);
        self.plugin_manager_window(ctx);
        self.settings_window(ctx);
        if !self.show_devices
            && let Some(note) = self.keyboard_mouse_note.take()
        {
            self.stop_audition_note(note);
        }
        if !self.midi_fx_editor.preview_visible {
            self.midi_fx_editor.preview_started = None;
        }
        self.finish_hover_help(ctx);
        if self.view != View::Arrangement
            || self.arrangement_selection.last().copied() != self.selected_clip
        {
            self.arrangement_selection.clear();
        }
        // A live TAP burst is one gesture: one undo step per burst.
        let tap_now = Instant::now();
        if let Some(left) = self.tap.burst_remaining(tap_now) {
            ctx.request_repaint_after(left + Duration::from_millis(20));
        }
        // The pointer release ends a TOUCH automation write (LATCH continues
        // until stop or disarm); the write is one undo step either way.
        if ctx.input(|i| i.pointer.any_released()) {
            self.automation_pointer_released();
        }
        // Before the history looks at this frame, so an answer that edits the
        // project becomes an ordinary undo step.
        let answered = self.poll_file_window(ctx);
        let gesture_active = ctx.input(|i| i.pointer.any_down())
            || ctx.wants_keyboard_input()
            || self.tap.burst_active(tap_now)
            || self
                .automation_gesture
                .as_ref()
                .is_some_and(|gesture| gesture.latch_holding);
        // Returns live below every other track; a track added after a
        // return moves above it in the same undo step.
        self.project.keep_returns_last();
        if self
            .master_focus
            .is_some_and(|was| was != self.selected_track)
        {
            self.master_focus = None;
        }
        let selection = self.editor_selection();
        let had_input = answered || ctx.input(|i| !i.events.is_empty() || i.pointer.any_released());
        self.history
            .observe_frame(&mut self.project, selection, gesture_active, had_input);
        // A pointer release outside every panel can leave a preview behind.
        // Dropping the stale preview never applies an uncommitted edit.
        let escaped = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if escaped && self.piano_note_drag.take().is_some() {
            self.status = "note edit canceled".into();
        }
        if escaped && self.clip_drag_origin_x.is_some() {
            self.cancel_clip_gesture();
            // End egui's own drag too, or the held button re-creates the preview.
            ctx.stop_dragging();
            self.status = "move canceled".into();
        }
        if !ctx.input(|i| i.pointer.any_down()) {
            // A tempo drag whose point stopped being interactive never reaches
            // its own stop handler; never leave its frozen snap behind.
            ctx.data_mut(clear_tempo_drag_freeze);
            self.cancel_clip_gesture();
            self.piano_lane_gesture = None;
            self.piano_rubber = None;
            self.piano_note_drag = None;
        }
        // A waiting sample must land after the final drag value, before
        // save completion checks the document revision.
        if !gesture_active {
            self.drain_decoded_pad();
        }
        // Apply save results after the visible project's input and history.
        // An edit or Record action delivered on this frame belongs to it.
        if self.pending_after_save.is_some() && gesture_active {
            ctx.request_repaint_after(Duration::from_millis(30));
        } else {
            self.poll_save(ctx);
        }
        // Clear cached pad drop geometry when no drum rack rendered this pass.
        self.finish_drum_rack_frame(ctx);
    }
}

/// Headless integration smoke test for the same MIDI synth and native PulseAudio
/// backend used by the GUI's Play button. Deliberately short and low volume.
pub fn smoke_audio() {
    let mut builder = GraphBuilder::new(48_000);
    let mut instrument = NodeSpec::midi(MIDI_OFFSET + 1);
    instrument.gain = 0.30;
    builder
        .add_node(instrument)
        .add_node(NodeSpec::master(MASTER_ID));
    builder.route(MIDI_OFFSET + 1, MASTER_ID, 1.0);
    let graph = builder.build().expect("valid MIDI demo graph");
    let config = DriverConfig {
        sample_rate: 48_000,
        backend_preference: Backend::Alsa,
        ..DriverConfig::default()
    };
    let mut driver =
        AudioDriver::start(graph, &config).unwrap_or_else(|e| panic!("audio backend: {e}"));
    println!(
        "audio smoke: {} / {}",
        driver.info().backend,
        driver.info().device
    );
    let telemetry = Arc::clone(driver.telemetry());
    driver
        .controller()
        .immediate(EngineCommand::Play)
        .expect("Play queued");
    driver
        .controller()
        .immediate(EngineCommand::NoteOn {
            node: MIDI_OFFSET + 1,
            note: 69,
            velocity: 90,
        })
        .expect("NoteOn queued");
    std::thread::sleep(Duration::from_millis(650));
    driver
        .controller()
        .immediate(EngineCommand::NoteOff {
            node: MIDI_OFFSET + 1,
            note: 69,
        })
        .expect("NoteOff queued");
    std::thread::sleep(Duration::from_millis(220));
    drop(driver);
    let peak = f32::from_bits(telemetry.output_peak_bits.load(Ordering::Relaxed));
    let callbacks = telemetry.callbacks.load(Ordering::Relaxed);
    println!("Audio smoke callbacks={callbacks}; peak={peak:.6}");
    assert!(
        callbacks > 0 && peak > 0.001,
        "midi demo generated no audible samples"
    );
}

/// The full name of a test, for tests that run themselves in a child process.
#[cfg(test)]
fn own_test(module: &str, name: &str) -> String {
    let (_crate, module) = module.split_once("::").expect("a test is inside a module");
    format!("{module}::{name}")
}

#[cfg(test)]
mod sample_rate_selection_tests {
    use super::Studio;

    #[test]
    fn uses_default_output_sink_even_if_unrelated_source_has_another_clock() {
        let info = "Default Sample Specification: s16le 2ch 48000Hz\nDefault Sink: alsa_output.usb-interface.analog-stereo\n";
        let sinks = "0\talsa_output.usb-interface.analog-stereo\tmodule-alsa-card.c\ts32le 2ch 44100Hz\tIDLE\n1\tother\tmodule-alsa-card.c\ts16le 2ch 48000Hz\tRUNNING\n";
        assert_eq!(Studio::default_sink_rate(info, sinks), Some(44_100));
    }

    #[test]
    fn bar_ruler_uses_the_real_time_signature() {
        let four_four = super::TimeSignature::new(4, 4).unwrap();
        let six_eight = super::TimeSignature::new(6, 8).unwrap();
        let seven_eight = super::TimeSignature::new(7, 8).unwrap();
        assert_eq!(super::bar_ticks_for(four_four), 4 * super::PPQ);
        assert_eq!(super::bar_ticks_for(six_eight), 3 * super::PPQ);
        assert_eq!(super::bar_ticks_for(seven_eight), 7 * super::PPQ / 2);
        // The old visual code highlighted every fourth quarter-note beat.
        // In 6/8 the real bar boundary is beat 3, not beat 4.
        let old_highlight = (0_i64..7).filter(|beat| beat % 4 == 0).collect::<Vec<_>>();
        let real_highlight = (0_i64..7)
            .filter(|beat| (beat * super::PPQ).rem_euclid(super::bar_ticks_for(six_eight)) == 0)
            .collect::<Vec<_>>();
        assert_eq!(old_highlight, vec![0, 4]);
        assert_eq!(real_highlight, vec![0, 3, 6]);
    }

    #[test]
    fn rejects_unsupported_or_unmatched_sink_rates() {
        let info = "Default Sink: alsa_output.usb-interface.analog-stereo\n";
        assert_eq!(
            Studio::default_sink_rate(info, "0\tother\talsa\ts32le 2ch 48000Hz\tIDLE\n"),
            None
        );
        assert_eq!(
            Studio::default_sink_rate(
                info,
                "0\talsa_output.usb-interface.analog-stereo\talsa\ts32le 2ch 192000Hz\tIDLE\n"
            ),
            None,
        );
    }

    #[test]
    fn displayed_playhead_compensates_reported_output_delay_without_underflow() {
        // 15 ms at 44.1 kHz is 661.5 → 661 frames of compensation.
        assert_eq!(
            Studio::displayed_playhead_frame(10_000, 15_000, 44_100),
            9_339
        );
        assert_eq!(Studio::displayed_playhead_frame(100, 15_000, 44_100), 0);
        assert_eq!(
            Studio::displayed_playhead_frame(220_500, 0, 44_100),
            220_500
        );
    }
}
