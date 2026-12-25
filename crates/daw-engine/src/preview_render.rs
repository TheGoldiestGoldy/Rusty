// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline factory previews: choose real content, render a deterministic
//! phrase through the normal engine path, normalize it and encode Ogg Vorbis.
//!
//! This module is used by the `render-previews` command. It is deliberately
//! not on the audio callback: it decodes files, allocates, hashes and encodes
//! on the caller's thread.

use std::io::Write;
use std::num::{NonZeroU8, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;

use daw_core::DrumRackState;
use daw_core::content::{AssetRecord, ContentLibrary, InstalledPack};
use daw_core::preview::{
    CODEC_BITRATE, CODEC_ID, MAX_SAMPLE_PREVIEW_SECONDS, MUSICAL_PREVIEW_SECONDS, PHRASE_VERSION,
    PreviewItem, PreviewPhrase, PreviewRole, RENDERER_VERSION, Sha256, fingerprint, instrument_id,
    kit_id, native_kit_id, native_preset_id, parse_role, preview_rel_path, role_for_asset,
    role_for_family, role_for_native_preset, sha256_file,
};
use daw_core::recorded::RecordedCatalogue;
use daw_core::sfz::Trigger;

use crate::arrangement_schedule::ArrangementSchedule;
use crate::drum_rack::{DrumRackParams, DrumRackShared};
use crate::engine::EngineCommand;
use crate::graph::{GraphBuilder, NodeSpec, Source, StereoFrame};
use crate::multisample::{
    LoadProgress, MultiSampleSet, MultiSamplerInstrument, MultiSamplerShared, load_multisample,
};
use crate::native::{NativeKind, NativeParamStore, build_native_instrument};
use crate::render_offline;
use crate::sequencer::ArrangementSequencer;

/// Fixed node ids for the one-instrument preview graph.
const PREVIEW_NODE: u32 = 1;
const PREVIEW_MASTER: u32 = 2;
/// Keep headroom before the master clamp; the preview is normalized after
/// rendering, so a loud instrument cannot be forced into clipping.
const PREVIEW_GAIN: f32 = 0.5;
/// Target peak for non-silent previews.
pub const TARGET_PEAK_DBFS: f32 = -6.0;
const SILENCE_PEAK: f32 = 1.0e-6;
/// Short edge fades avoid clicks without eating a musical attack.
const MUSICAL_FADE_IN_S: f32 = 0.005;
const MUSICAL_FADE_OUT_S: f32 = 0.020;
const SAMPLE_FADE_IN_S: f32 = 0.002;
const SAMPLE_FADE_OUT_S: f32 = 0.020;
const LOOP_FADE_S: f32 = 0.010;

/// What produced this preview. The manifest keeps the identity; this enum is
/// only needed while rendering.
#[derive(Clone, Debug)]
pub enum PreviewSource {
    NativePreset {
        kind: NativeKind,
        preset: String,
        values: Vec<f32>,
    },
    NativeDrumKit {
        kit: String,
    },
    Multisample {
        sfz: PathBuf,
        boundary: PathBuf,
    },
    DrumKit {
        pads: Vec<PreviewPad>,
    },
    Sample {
        path: PathBuf,
    },
}

#[derive(Clone, Debug)]
pub struct PreviewPad {
    pub note: u8,
    pub role: String,
    pub source: PadSource,
    /// Volume the pad gets when the kit loads into a rack.
    pub gain: f32,
}

#[derive(Clone, Debug)]
pub enum PadSource {
    File(PathBuf),
    Factory { kit: String, voice: String },
}

/// A catalog entry ready to render.
#[derive(Clone, Debug)]
pub struct PreviewCandidate {
    pub item: PreviewItem,
    pub source: PreviewSource,
    /// Hash of the content/preset inputs, before renderer/phrase/codec are
    /// folded into the final manifest fingerprint.
    pub source_hash: String,
}

impl PreviewCandidate {
    /// Every input that can change the file. The renderer version, phrase
    /// version and codec identity are included so a code change invalidates
    /// old previews even when the sample bytes did not move.
    pub fn fingerprint(&self) -> String {
        self.fingerprint_with_phrase_data(phrase_data(self.item.role))
    }

    fn fingerprint_with_phrase_data(&self, phrase_data: &str) -> String {
        fingerprint(&[
            "renderer",
            RENDERER_VERSION,
            "phrase",
            PHRASE_VERSION,
            "phrase-set",
            phrase_data,
            "codec",
            CODEC_ID,
            "source",
            &self.source_hash,
        ])
    }

    pub fn preview_path(&self, fingerprint: &str) -> String {
        preview_rel_path(
            &self.item.kind,
            &self.item.pack,
            &self.item.name,
            fingerprint,
        )
    }
}

/// One rendered preview, ready to encode. `pcm` is interleaved stereo f32.
#[derive(Clone, Debug)]
pub struct RenderedPreview {
    pub pcm: Vec<f32>,
    pub duration_s: f32,
    pub peak_dbfs: f32,
    pub phrase_id: String,
    pub pcm_sha256: String,
}

/// A deterministic demo phrase stored in `tools/content/demo-phrases/`.
#[derive(Clone, Debug)]
pub struct DemoPhrase {
    pub id: String,
    pub bpm: f32,
    pub beats_per_bar: u8,
    pub bars: u8,
    pub notes: Vec<DemoNote>,
}

#[derive(Clone, Debug)]
pub struct DemoNote {
    pub beat: f32,
    pub pitch: DemoPitch,
    pub velocity: u8,
    pub beats: f32,
}

#[derive(Clone, Debug)]
pub enum DemoPitch {
    Midi(u8),
    Drum(String),
}

const LEAD_JSON: &str = include_str!("../../../tools/content/demo-phrases/lead.json");
const KEYS_JSON: &str = include_str!("../../../tools/content/demo-phrases/keys.json");
const BASS_JSON: &str = include_str!("../../../tools/content/demo-phrases/bass.json");
const DRUMS_JSON: &str = include_str!("../../../tools/content/demo-phrases/drums.json");

fn phrase_data(role: PreviewRole) -> &'static str {
    match role.phrase() {
        Some(PreviewPhrase::Lead) => LEAD_JSON,
        Some(PreviewPhrase::Keys) => KEYS_JSON,
        Some(PreviewPhrase::Bass) => BASS_JSON,
        Some(PreviewPhrase::Drums) => DRUMS_JSON,
        None => "sample",
    }
}

#[derive(Deserialize)]
struct RawPhrase {
    id: String,
    bpm: f32,
    beats_per_bar: u8,
    bars: u8,
    notes: Vec<RawNote>,
}

#[derive(Deserialize)]
struct RawNote {
    beat: f32,
    #[serde(default)]
    note: Option<u8>,
    #[serde(default)]
    drum: Option<String>,
    velocity: u8,
    #[serde(default = "default_note_beats")]
    beats: f32,
}

fn default_note_beats() -> f32 {
    0.1
}

/// Parse the embedded phrase for a role.
pub fn phrase_for(role: PreviewRole) -> Result<DemoPhrase, String> {
    let (text, expected) = match role.phrase() {
        Some(PreviewPhrase::Lead) => (LEAD_JSON, "lead"),
        Some(PreviewPhrase::Keys) => (KEYS_JSON, "keys"),
        Some(PreviewPhrase::Bass) => (BASS_JSON, "bass"),
        Some(PreviewPhrase::Drums) => (DRUMS_JSON, "drums"),
        None => return Err(format!("role {} has no musical phrase", role.label())),
    };
    let raw: RawPhrase = serde_json::from_str(text)
        .map_err(|error| format!("Demo phrase for {expected}: {error}"))?;
    if !raw.bpm.is_finite() || raw.bpm <= 0.0 {
        return Err(format!("Demo phrase {} has an invalid tempo", raw.id));
    }
    if raw.beats_per_bar == 0 || raw.bars == 0 {
        return Err(format!("Demo phrase {} has an empty bar", raw.id));
    }
    let total_beats = f32::from(raw.beats_per_bar) * f32::from(raw.bars);
    let mut notes = Vec::with_capacity(raw.notes.len());
    for note in raw.notes {
        if !note.beat.is_finite() || note.beat < 0.0 || note.beat >= total_beats {
            return Err(format!(
                "Demo phrase {} has a note outside its bars",
                raw.id
            ));
        }
        if !note.beats.is_finite()
            || note.beats <= 0.0
            || note.beat + note.beats > total_beats + 0.001
        {
            return Err(format!(
                "Demo phrase {} has a note past the phrase end",
                raw.id
            ));
        }
        if note.velocity == 0 || note.velocity > 127 {
            return Err(format!("Demo phrase {} has a bad velocity", raw.id));
        }
        let pitch = match (note.note, note.drum) {
            (Some(note), None) if note <= 127 => DemoPitch::Midi(note),
            (None, Some(drum)) if !drum.trim().is_empty() => DemoPitch::Drum(drum),
            _ => return Err(format!("Demo phrase {} has a note with no pitch", raw.id)),
        };
        notes.push(DemoNote {
            beat: note.beat,
            pitch,
            velocity: note.velocity,
            beats: note.beats,
        });
    }
    Ok(DemoPhrase {
        id: raw.id,
        bpm: raw.bpm,
        beats_per_bar: raw.beats_per_bar,
        bars: raw.bars,
        notes,
    })
}

impl DemoPhrase {
    pub fn seconds(&self) -> f32 {
        f32::from(self.beats_per_bar) * f32::from(self.bars) * 60.0 / self.bpm
    }
}

/// Build the deterministic fixture list from actual installed content. A
/// missing pack is reported, not invented.
pub fn fixture_candidates(library: &ContentLibrary) -> (Vec<PreviewCandidate>, Vec<String>) {
    enum Selector {
        Exact(&'static str),
        First {
            pack: &'static str,
            kind: &'static str,
        },
    }
    const FIXTURES: &[Selector] = &[
        Selector::Exact("native:rusty-syn-1:Mono Glide"),
        Selector::Exact("native:rusty-syn-1:Solid Backing"),
        Selector::Exact("native:rusty-pno-1:Concert Piano"),
        Selector::Exact("native:rusty-syn-1:303 Saw Bass"),
        Selector::Exact("native:drum-rack:Boom Kit"),
        Selector::Exact("ganjo:instrument:ganjo.sfz"),
        Selector::First {
            pack: "octal-house-core",
            kind: "kit",
        },
        Selector::First {
            pack: "phazite-sounds",
            kind: "one-shot",
        },
        Selector::First {
            pack: "stargate-sample-pack",
            kind: "loop",
        },
    ];
    let all = all_candidates(library);
    let mut selected = Vec::new();
    let mut missing = Vec::new();
    for selector in FIXTURES {
        match selector {
            Selector::Exact(id) => match all.iter().find(|candidate| candidate.item.id == *id) {
                Some(candidate) => selected.push(candidate.clone()),
                None => missing.push((*id).to_string()),
            },
            Selector::First { pack, kind } => match all
                .iter()
                .filter(|candidate| candidate.item.pack == *pack && candidate.item.kind == *kind)
                .min_by(|a, b| a.item.id.cmp(&b.item.id))
            {
                Some(candidate) => selected.push(candidate.clone()),
                None => missing.push(format!("{pack}: first {kind}")),
            },
        }
    }
    (selected, missing)
}

/// Every built-in preset and synthesized factory kit.
pub fn native_candidates() -> Vec<PreviewCandidate> {
    let mut out = Vec::new();
    for kind in NativeKind::ALL {
        for preset in kind.presets() {
            let role = role_for_native_preset(kind.bank(), preset.name);
            let value_bits = preset
                .values
                .iter()
                .map(|value| value.to_bits().to_string())
                .collect::<Vec<_>>()
                .join(",");
            let id = native_preset_id(kind.bank(), preset.name);
            out.push(PreviewCandidate {
                item: PreviewItem {
                    id,
                    name: format!("{} · {}", kind.code(), preset.name),
                    role,
                    kind: "native-preset".into(),
                    pack: String::new(),
                    source: preset.name.into(),
                    ..PreviewItem::default()
                },
                source: PreviewSource::NativePreset {
                    kind,
                    preset: preset.name.into(),
                    values: preset.values.to_vec(),
                },
                source_hash: fingerprint(&[
                    "native-preset",
                    kind.code(),
                    kind.bank(),
                    preset.name,
                    &value_bits,
                ]),
            });
        }
    }
    for kit in crate::drum_synth::factory_kits() {
        let voices = kit
            .voices
            .iter()
            .map(|(voice, note)| format!("{voice}:{note}"))
            .collect::<Vec<_>>()
            .join(",");
        out.push(PreviewCandidate {
            item: PreviewItem {
                id: native_kit_id(kit.name),
                name: format!("DRUM RACK · {}", kit.name),
                role: PreviewRole::Kit,
                kind: "kit".into(),
                pack: String::new(),
                source: kit.name.into(),
                ..PreviewItem::default()
            },
            source: PreviewSource::NativeDrumKit {
                kit: kit.name.into(),
            },
            source_hash: fingerprint(&["native-drum-kit", "mixed", kit.name, &voices]),
        });
    }
    out
}

/// An installed instrument the recorded catalogue does not accept. It is
/// reported so callers can name what was skipped; no preview is rendered or
/// written for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExcludedPreview {
    pub pack: String,
    pub id: String,
    pub reason: String,
}

/// Every factory instrument, kit, one-shot and loop. Duplicate assets are
/// skipped; their canonical copy gets the preview. Instruments that the
/// embedded recorded catalogue does not accept are excluded explicitly:
/// rejected or needs-review mappings never get invented or silent previews.
pub fn content_candidates_report(
    library: &ContentLibrary,
) -> (Vec<PreviewCandidate>, Vec<ExcludedPreview>) {
    content_candidates_inner(library, true)
}

/// The accepted instrument/kit packaging scope: accepted recorded-catalogue
/// instruments plus every installed drum kit. One-shot, loop and native
/// previews are outside this selection.
pub fn accepted_scope_candidates_report(
    library: &ContentLibrary,
) -> (Vec<PreviewCandidate>, Vec<ExcludedPreview>) {
    content_candidates_inner(library, false)
}

fn content_candidates_inner(
    library: &ContentLibrary,
    include_assets: bool,
) -> (Vec<PreviewCandidate>, Vec<ExcludedPreview>) {
    let catalogue = RecordedCatalogue::embedded();
    let mut out = Vec::new();
    let mut excluded = Vec::new();
    for pack in &library.packs {
        let pack_hash = pack_content_hash(pack);
        for instrument in &pack.manifest.instruments {
            let id = instrument_id(&pack.manifest.id, &instrument.sfz);
            match catalogue.get(&pack.manifest.id, &instrument.sfz) {
                Some(patch) if patch.accepted => {}
                Some(patch) => {
                    let reason = if patch.reasons.is_empty() {
                        "not accepted by the recorded catalogue".to_string()
                    } else {
                        format!(
                            "not accepted by the recorded catalogue: {}",
                            patch.reasons.join("; ")
                        )
                    };
                    excluded.push(ExcludedPreview {
                        pack: pack.manifest.id.clone(),
                        id,
                        reason,
                    });
                    continue;
                }
                None => {
                    excluded.push(ExcludedPreview {
                        pack: pack.manifest.id.clone(),
                        id,
                        reason: "not in the recorded catalogue".into(),
                    });
                    continue;
                }
            }
            let role = parse_role(&instrument.preview_role)
                .unwrap_or_else(|| role_for_family(&instrument.family));
            let Some(sfz_path) = pack.file(&instrument.sfz) else {
                continue;
            };
            let sfz_hash = sha256_file(&sfz_path).unwrap_or_else(|_| "missing".into());
            out.push(PreviewCandidate {
                item: PreviewItem {
                    id,
                    name: format!("{} · {}", pack.manifest.name, instrument.name),
                    role,
                    kind: "instrument".into(),
                    pack: pack.manifest.id.clone(),
                    source: instrument.sfz.clone(),
                    ..PreviewItem::default()
                },
                source: PreviewSource::Multisample {
                    sfz: sfz_path,
                    boundary: pack.dir.clone(),
                },
                source_hash: fingerprint(&[
                    "instrument",
                    &pack.manifest.id,
                    &pack.manifest.version,
                    &instrument.sfz,
                    &sfz_hash,
                    &pack_hash,
                ]),
            });
        }
        for kit in &pack.manifest.kits {
            let role = parse_role(&kit.preview_role).unwrap_or(PreviewRole::Kit);
            let sounds = kit
                .pads
                .iter()
                .map(|pad| daw_core::DrumPad {
                    sample: Some(daw_core::SampleRef::Content {
                        pack: pack.manifest.id.clone(),
                        path: pad.path.clone(),
                    }),
                    ..daw_core::DrumPad::empty(pad.note)
                })
                .collect::<Vec<_>>();
            let pads = kit
                .pads
                .iter()
                .zip(crate::drum_mix::kit_gains(&sounds))
                .filter_map(|(pad, gain)| {
                    Some(PreviewPad {
                        note: pad.note,
                        role: pad.role.clone(),
                        source: PadSource::File(pack.file(&pad.path)?),
                        gain: gain.unwrap_or(1.0),
                    })
                })
                .collect::<Vec<_>>();
            let pad_key = kit
                .pads
                .iter()
                .map(|pad| format!("{}:{}:{}", pad.note, pad.role, pad.path))
                .collect::<Vec<_>>()
                .join(",");
            out.push(PreviewCandidate {
                item: PreviewItem {
                    id: kit_id(&pack.manifest.id, &kit.name),
                    name: format!("{} · {}", pack.manifest.name, kit.name),
                    role,
                    kind: "kit".into(),
                    pack: pack.manifest.id.clone(),
                    source: kit.name.clone(),
                    ..PreviewItem::default()
                },
                source: PreviewSource::DrumKit { pads },
                source_hash: fingerprint(&[
                    "kit",
                    "mixed",
                    &pack.manifest.id,
                    &pack.manifest.version,
                    &kit.name,
                    &pad_key,
                    &pack_hash,
                ]),
            });
        }
        if !include_assets {
            continue;
        }
        for asset in &pack.assets {
            let Some(default_role) = role_for_asset(&asset.kind) else {
                continue;
            };
            if asset.duplicate_of.is_some() {
                continue;
            }
            let role = parse_role(&asset.preview_role).unwrap_or(default_role);
            out.push(PreviewCandidate {
                item: PreviewItem {
                    id: asset.id.clone(),
                    name: asset.name.clone(),
                    role,
                    kind: asset.kind.clone(),
                    pack: pack.manifest.id.clone(),
                    source: asset.path.clone(),
                    ..PreviewItem::default()
                },
                source: PreviewSource::Sample {
                    path: pack.file(&asset.path).unwrap_or_default(),
                },
                source_hash: asset_source_hash(pack, asset),
            });
        }
    }
    (out, excluded)
}

/// Every factory instrument, kit, one-shot and loop, excluding instruments
/// that are not accepted recorded-catalogue patches.
pub fn content_candidates(library: &ContentLibrary) -> Vec<PreviewCandidate> {
    content_candidates_report(library).0
}

pub fn all_candidates(library: &ContentLibrary) -> Vec<PreviewCandidate> {
    let mut out = native_candidates();
    out.extend(content_candidates(library));
    out.sort_by(|a, b| a.item.id.cmp(&b.item.id));
    out
}

/// Reuse the instrument loader's WAV fallback for factory files whose PCM
/// headers are accepted by common players but rejected by Symphonia.
fn decode_preview_source(path: &Path, rate: u32) -> Result<Source, String> {
    match crate::decode_to_source(path, rate, 0) {
        Ok(source) => Ok(source),
        Err(error) => {
            let zone = crate::multisample::decode_zone_sample(path)
                .map_err(|_| format!("Decode {}: {error}", path.display()))?;
            let frames: Vec<_> = zone
                .data
                .chunks_exact(zone.channels)
                .map(|samples| StereoFrame {
                    left: f32::from(samples[0]) / 32768.0,
                    right: f32::from(*samples.get(1).unwrap_or(&samples[0])) / 32768.0,
                })
                .collect();
            // The file names its own rate, and an absurd one must not reach
            // the resampler.
            let frames = crate::audio_file::check_chunked_resampler_workspace(zone.rate, rate)
                .and_then(|()| crate::audio_file::resample_band_limited(&frames, zone.rate, rate))
                .map_err(|error| format!("Resample {}: {error}", path.display()))?;
            Ok(Source::Samples {
                frames: frames.into(),
                start_frame: 0,
            })
        }
    }
}

fn pack_content_hash(pack: &InstalledPack) -> String {
    let mut hashes = pack
        .assets
        .iter()
        .map(|asset| format!("{}:{}", asset.path, asset.sha256))
        .collect::<Vec<_>>();
    hashes.sort();
    fingerprint(&[
        "pack",
        &pack.manifest.id,
        &pack.manifest.version,
        &hashes.join("\n"),
    ])
}

fn asset_source_hash(pack: &InstalledPack, asset: &AssetRecord) -> String {
    fingerprint(&[
        "asset",
        &pack.manifest.id,
        &asset.sha256,
        &asset.bytes.to_string(),
        &asset.kind,
        asset.processing.as_deref().unwrap_or(""),
    ])
}

/// Render a candidate to normalized interleaved stereo PCM.
pub fn render_candidate(
    candidate: &PreviewCandidate,
    rate: u32,
) -> Result<RenderedPreview, String> {
    if rate < 8_000 {
        return Err("preview sample rate must be at least 8 kHz".into());
    }
    match &candidate.source {
        PreviewSource::Sample { path } => {
            let source = decode_preview_source(path, rate)?;
            let Source::Samples { frames, .. } = source else {
                return Err(format!("{} did not decode to samples", path.display()));
            };
            let max_frames = match candidate.item.role {
                PreviewRole::Loop => (MUSICAL_PREVIEW_SECONDS * rate as f32).round() as usize,
                _ => (MAX_SAMPLE_PREVIEW_SECONDS * rate as f32).round() as usize,
            };
            let take = frames.len().min(max_frames);
            let mut pcm = Vec::with_capacity(take * 2);
            for frame in &frames[..take] {
                pcm.push(frame.left);
                pcm.push(frame.right);
            }
            let (fade_in, fade_out) = if candidate.item.role == PreviewRole::Loop {
                (LOOP_FADE_S, LOOP_FADE_S)
            } else {
                (SAMPLE_FADE_IN_S, SAMPLE_FADE_OUT_S)
            };
            apply_fade(&mut pcm, rate, fade_in, fade_out);
            finish(pcm, rate, format!("sample-{}", candidate.item.kind))
        }
        _ => {
            let role = candidate.item.role;
            let mut phrase = phrase_for(role)?;
            let source = build_source(candidate, rate, &mut phrase)?;
            let drum_notes = drum_note_map(candidate);
            let events = phrase_events(&phrase, rate, &drum_notes)?;
            let mut builder = GraphBuilder::new(rate);
            let mut node = NodeSpec::midi(PREVIEW_NODE);
            node.source = source;
            node.gain = PREVIEW_GAIN;
            builder.add_node(node);
            builder.add_node(NodeSpec::master(PREVIEW_MASTER));
            builder.route(PREVIEW_NODE, PREVIEW_MASTER, 1.0);
            let mut graph = builder
                .build()
                .map_err(|error| format!("Preview graph: {error:?}"))?;
            let schedule = ArrangementSchedule::new(events, Vec::new());
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let frames = (MUSICAL_PREVIEW_SECONDS * rate as f32).round() as u64;
            let mut pcm = Vec::with_capacity(frames as usize * 2);
            render_offline(graph, frames, &[], |chunk| {
                pcm.extend_from_slice(chunk);
                Ok::<(), String>(())
            })
            .map_err(|error| error.to_string())?;
            apply_fade(&mut pcm, rate, MUSICAL_FADE_IN_S, MUSICAL_FADE_OUT_S);
            finish(pcm, rate, phrase.id)
        }
    }
}

fn build_source(
    candidate: &PreviewCandidate,
    rate: u32,
    phrase: &mut DemoPhrase,
) -> Result<Source, String> {
    match &candidate.source {
        PreviewSource::NativePreset { kind, values, .. } => {
            let store = NativeParamStore::new(values);
            Ok(Source::SoundFont {
                instrument: build_native_instrument(*kind, rate, store),
            })
        }
        PreviewSource::Multisample { sfz, boundary } => {
            let progress = LoadProgress::default();
            let set = load_multisample(sfz, Some(boundary), &progress)
                .map_err(|error| format!("Load {}: {error}", sfz.display()))?;
            fit_multisample_phrase(phrase, &set)?;
            let shared = MultiSamplerShared::new(&daw_core::MultiSamplerState::default());
            Ok(Source::SoundFont {
                instrument: Box::new(MultiSamplerInstrument::new(rate, Arc::new(set), shared)),
            })
        }
        PreviewSource::NativeDrumKit { kit } => {
            let factory = crate::drum_synth::factory_kits()
                .iter()
                .find(|candidate| candidate.name == kit)
                .ok_or_else(|| format!("Unknown factory kit {kit}"))?;
            let mut rack = DrumRackState::default();
            let mut samples: [Option<Arc<[StereoFrame]>>; daw_core::DRUM_PADS] =
                core::array::from_fn(|_| None);
            for (voice, note) in factory.voices {
                let Some(pad_index) = rack.pad_for_note(*note) else {
                    continue;
                };
                let frames = crate::drum_synth::render_factory_voice(kit, voice, rate)
                    .ok_or_else(|| format!("Render factory voice {kit}/{voice}"))?;
                samples[pad_index] = Some(Arc::from(frames.into_boxed_slice()));
                rack.pads[pad_index].sample = Some(daw_core::SampleRef::Factory {
                    kit: kit.clone(),
                    voice: (*voice).into(),
                });
            }
            crate::drum_mix::mix_kit(&mut rack.pads);
            let params = DrumRackParams::from_state(&rack);
            let shared = DrumRackShared::new(params);
            Ok(Source::SoundFont {
                instrument: Box::new(crate::DrumRackInstrument::new(rate, samples, shared)),
            })
        }
        PreviewSource::DrumKit { pads } => {
            let mut rack = DrumRackState::default();
            let mut samples: [Option<Arc<[StereoFrame]>>; daw_core::DRUM_PADS] =
                core::array::from_fn(|_| None);
            let mut used = [false; daw_core::DRUM_PADS];
            for pad in pads {
                let index = rack
                    .pad_for_note(pad.note)
                    .or_else(|| used.iter().position(|used| !used));
                let Some(index) = index else { continue };
                rack.pads[index].note = pad.note;
                rack.pads[index].gain = pad.gain;
                used[index] = true;
                let frames = match &pad.source {
                    PadSource::File(path) => match decode_preview_source(path, rate)? {
                        Source::Samples { frames, .. } => frames,
                        _ => continue,
                    },
                    PadSource::Factory { kit, voice } => {
                        let rendered = crate::drum_synth::render_factory_voice(kit, voice, rate)
                            .ok_or_else(|| format!("Render factory voice {kit}/{voice}"))?;
                        Arc::from(rendered.into_boxed_slice())
                    }
                };
                samples[index] = Some(frames);
            }
            let params = DrumRackParams::from_state(&rack);
            let shared = DrumRackShared::new(params);
            Ok(Source::SoundFont {
                instrument: Box::new(crate::DrumRackInstrument::new(rate, samples, shared)),
            })
        }
        PreviewSource::Sample { .. } => Err("sample candidates do not use a graph".into()),
    }
}

/// Keep the phrase in its original register when playable, otherwise prefer a
/// single octave shift. Narrow or sparse instruments need individual notes
/// folded to the nearest mapped key. Match the loaded zones rather than the
/// SFZ's advertised range: unavailable samples are absent from this set.
fn fit_multisample_phrase(phrase: &mut DemoPhrase, set: &MultiSampleSet) -> Result<(), String> {
    // Percussion SFZs can be a single mapped drum, not a GM kit. Use the
    // beat's reference pitches, then fit them to the SFZ just like melody notes.
    for note in &mut phrase.notes {
        if let DemoPitch::Drum(role) = &note.pitch {
            let pitch = drum_note(role, &[]).ok_or_else(|| format!("Unknown drum role {role}"))?;
            note.pitch = DemoPitch::Midi(pitch);
        }
    }
    let mut keys = [const { Vec::new() }; 128];
    for zone in &set.zones {
        let region = &zone.region;
        if region.on_cc64.is_some()
            || region.cc_conditions.iter().any(|&(controller, lo, hi)| {
                let value = set.default_cc(controller);
                value < lo || value > hi
            })
            || region
                .sw_last
                .is_some_and(|switch| Some(switch) != set.sw_default)
            || region.trigger == Trigger::Legato
        {
            continue;
        }
        for key in region.lokey..=region.hikey.min(127) {
            if !set
                .sw_range
                .is_some_and(|(lo, hi)| (lo..=hi).contains(&key))
            {
                keys[usize::from(key)].push(region);
            }
        }
    }
    let playable: Vec<_> = keys
        .iter()
        .enumerate()
        .filter(|(_, zones)| !zones.is_empty())
        .collect();
    if playable.is_empty() {
        return Err(format!(
            "{} has no playable keys at its default articulation",
            set.name
        ));
    }
    let octave = (-10_i16..=10)
        .max_by_key(|octave| {
            let hits = phrase
                .notes
                .iter()
                .filter(|note| {
                    let DemoPitch::Midi(pitch) = note.pitch else {
                        return false;
                    };
                    let shifted = i16::from(pitch) + 12 * octave;
                    (0..128).contains(&shifted) && !keys[shifted as usize].is_empty()
                })
                .count();
            (hits, -octave.abs(), *octave)
        })
        .unwrap();
    for note in &mut phrase.notes {
        let DemoPitch::Midi(pitch) = &mut note.pitch else {
            continue;
        };
        let desired = i16::from(*pitch) + 12 * octave;
        let &(key, zones) = playable
            .iter()
            .min_by_key(|(key, _)| (desired - *key as i16).abs())
            .unwrap();
        *pitch = key as u8;
        if !zones
            .iter()
            .any(|zone| zone.velocity_gain(note.velocity).is_some())
        {
            note.velocity = (1_u8..=127)
                .filter(|&velocity| {
                    zones
                        .iter()
                        .any(|zone| zone.velocity_gain(velocity).is_some())
                })
                .min_by_key(|velocity| velocity.abs_diff(note.velocity))
                .ok_or_else(|| format!("{} has no playable velocity for key {key}", set.name))?;
        }
    }
    // Narrow mappings can collapse chord tones onto one key. Emit only one
    // note-on for that key at the same beat, so note-off releases it cleanly.
    let mut last_beat = [None; 128];
    phrase.notes.retain(|note| {
        let DemoPitch::Midi(pitch) = note.pitch else {
            return true;
        };
        let last = &mut last_beat[usize::from(pitch)];
        last.replace(note.beat) != Some(note.beat)
    });
    Ok(())
}

fn phrase_events(
    phrase: &DemoPhrase,
    rate: u32,
    drum_notes: &[(String, u8)],
) -> Result<Vec<(u64, EngineCommand)>, String> {
    let seconds_per_beat = 60.0 / phrase.bpm;
    let end_frame = (phrase.seconds() * rate as f32).round() as u64;
    let mut events = Vec::with_capacity(phrase.notes.len() * 2);
    for note in &phrase.notes {
        let pitch = match &note.pitch {
            DemoPitch::Midi(note) => *note,
            DemoPitch::Drum(name) => {
                drum_note(name, drum_notes).ok_or_else(|| format!("No pad for drum role {name}"))?
            }
        };
        let start = (note.beat * seconds_per_beat * rate as f32).round() as u64;
        let length = (note.beats * seconds_per_beat * rate as f32)
            .round()
            .max(1.0) as u64;
        let end = (start + length).min(end_frame);
        events.push((
            start.min(end_frame),
            EngineCommand::NoteOn {
                node: PREVIEW_NODE,
                note: pitch,
                velocity: note.velocity,
            },
        ));
        events.push((
            end,
            EngineCommand::NoteOff {
                node: PREVIEW_NODE,
                note: pitch,
            },
        ));
    }
    Ok(events)
}

fn drum_note(name: &str, map: &[(String, u8)]) -> Option<u8> {
    let wanted = normalize_drum(name);
    let exact = map.iter().find(|(role, _)| normalize_drum(role) == wanted);
    if let Some((_, note)) = exact {
        return Some(*note);
    }
    // Toms share one role in many packs; choose the requested one by order.
    if wanted == "low tom" || wanted == "mid tom" || wanted == "high tom" {
        let mut toms = map
            .iter()
            .filter(|(role, _)| normalize_drum(role) == "tom")
            .map(|(_, note)| *note)
            .collect::<Vec<_>>();
        toms.sort_unstable();
        let index = match wanted.as_str() {
            "low tom" => 0,
            "mid tom" => 1,
            _ => 2,
        };
        if let Some(note) = toms.get(index).or_else(|| toms.first()) {
            return Some(*note);
        }
    }
    let fallback = match wanted.as_str() {
        "kick" => 36,
        "snare" => 38,
        "closed hat" => 42,
        "open hat" => 46,
        "low tom" => 45,
        "mid tom" => 47,
        "high tom" => 50,
        "crash" => 49,
        _ => return None,
    };
    Some(fallback)
}

fn normalize_drum(name: &str) -> String {
    let normalized = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    match normalized.as_str() {
        "ch" | "hh" | "closedhh" | "closed hihat" | "hihat closed" => "closed hat".into(),
        "oh" | "openhh" | "open hihat" | "hihat open" => "open hat".into(),
        "bd" | "bass drum" => "kick".into(),
        "sd" => "snare".into(),
        other => other.into(),
    }
}

fn drum_note_map(candidate: &PreviewCandidate) -> Vec<(String, u8)> {
    match &candidate.source {
        PreviewSource::DrumKit { pads } => pads
            .iter()
            .map(|pad| (pad.role.clone(), pad.note))
            .collect(),
        PreviewSource::NativeDrumKit { kit } => crate::drum_synth::factory_kits()
            .iter()
            .find(|candidate| candidate.name == kit)
            .map(|kit| {
                kit.voices
                    .iter()
                    .map(|(voice, note)| ((*voice).to_string(), *note))
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn apply_fade(pcm: &mut [f32], rate: u32, fade_in_s: f32, fade_out_s: f32) {
    let frames = pcm.len() / 2;
    let fade_in = (fade_in_s * rate as f32).round() as usize;
    let fade_out = (fade_out_s * rate as f32).round() as usize;
    if fade_in > 0 {
        let count = fade_in.min(frames);
        for index in 0..count {
            let gain = index as f32 / count as f32;
            pcm[index * 2] *= gain;
            pcm[index * 2 + 1] *= gain;
        }
    }
    if fade_out > 0 {
        let count = fade_out.min(frames);
        for index in 0..count {
            let position = frames - 1 - index;
            let gain = index as f32 / count as f32;
            pcm[position * 2] *= gain;
            pcm[position * 2 + 1] *= gain;
        }
    }
}

fn finish(mut pcm: Vec<f32>, rate: u32, phrase_id: String) -> Result<RenderedPreview, String> {
    if !pcm.len().is_multiple_of(2) {
        return Err("preview PCM is not stereo".into());
    }
    if pcm.iter().any(|sample| !sample.is_finite()) {
        return Err("preview render produced a non-finite sample".into());
    }
    let peak = pcm
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    if peak <= SILENCE_PEAK {
        return Err("preview rendered silence".into());
    }
    let target = 10.0_f32.powf(TARGET_PEAK_DBFS / 20.0);
    let gain = target / peak;
    for sample in &mut pcm {
        *sample = (*sample * gain).clamp(-1.0, 1.0);
    }
    let frames = pcm.len() / 2;
    let duration_s = frames as f32 / rate as f32;
    let pcm_sha256 = hash_samples(&pcm);
    Ok(RenderedPreview {
        pcm,
        duration_s,
        peak_dbfs: TARGET_PEAK_DBFS,
        phrase_id,
        pcm_sha256,
    })
}

/// Strict verification of a manifest preview member. Checks the encoded byte
/// size, complete Ogg container with valid CRC and end-of-stream page,
/// Vorbis/48 kHz/stereo codec identity, decoded duration within codec
/// tolerance, finite samples and non-silence. Populated decoders treat
/// unexpected EOF and per-packet decode errors permissively, so retained
/// preview validation cannot rely on that path alone.
pub fn verify_preview_audio(
    path: &Path,
    expected_bytes: u64,
    expected_duration_s: f32,
) -> Result<(), String> {
    use symphonia::core::{
        audio::SampleBuffer,
        codecs::{CODEC_TYPE_VORBIS, DecoderOptions},
        errors::Error as SymphoniaError,
        formats::FormatOptions,
        io::MediaSourceStream,
        meta::MetadataOptions,
        probe::Hint,
    };
    use symphonia::default::{get_codecs, get_probe};

    const SAMPLE_RATE: u32 = 48_000;
    const DURATION_TOLERANCE_SECONDS: f64 = 0.05;

    if !expected_duration_s.is_finite() || expected_duration_s <= 0.0 {
        return Err(format!(
            "manifest duration {expected_duration_s} is not a positive finite value"
        ));
    }
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("preview member is not a regular file".into());
    }
    if metadata.len() != expected_bytes {
        return Err(format!(
            "encoded size {} does not match manifest size {expected_bytes}",
            metadata.len()
        ));
    }

    // Parse every Ogg page: capture/version/serial/sequence, CRC, no trailing
    // data, first packet Vorbis identification, and an EOS page carrying the
    // final granule duration. Both passes use descriptors from the same open.
    let mut reader = std::io::BufReader::new(file.try_clone().map_err(|error| error.to_string())?);
    let mut serial: Option<u32> = None;
    let mut next_sequence = 0_u32;
    let mut page_count = 0_u64;
    let mut saw_eos = false;
    let mut final_granule = None;
    loop {
        let mut header = [0_u8; 27];
        let mut filled = 0_usize;
        while filled < header.len() {
            let read = std::io::Read::read(&mut reader, &mut header[filled..])
                .map_err(|error| error.to_string())?;
            if read == 0 {
                if filled == 0 {
                    break;
                }
                return Err("truncated Ogg page header".into());
            }
            filled += read;
        }
        if filled == 0 {
            break;
        }
        if saw_eos {
            return Err("trailing data after Ogg end-of-stream page".into());
        }
        if &header[..4] != b"OggS" {
            return Err("missing OggS page capture pattern".into());
        }
        if header[4] != 0 {
            return Err(format!("unsupported Ogg stream version {}", header[4]));
        }
        let flags = header[5];
        let granule = u64::from_le_bytes(header[6..14].try_into().unwrap());
        let page_serial = u32::from_le_bytes(header[14..18].try_into().unwrap());
        let sequence = u32::from_le_bytes(header[18..22].try_into().unwrap());
        let checksum = u32::from_le_bytes(header[22..26].try_into().unwrap());
        let segment_count = usize::from(header[26]);
        if page_count == 0 {
            if flags & 0x02 == 0 {
                return Err("first Ogg page lacks beginning-of-stream flag".into());
            }
            if sequence != 0 {
                return Err("first Ogg page sequence is not zero".into());
            }
            serial = Some(page_serial);
        } else {
            if serial != Some(page_serial) {
                return Err("Ogg stream serial changed mid-stream".into());
            }
            if flags & 0x02 != 0 {
                return Err("unexpected beginning-of-stream flag mid-stream".into());
            }
            if sequence != next_sequence {
                return Err(format!(
                    "Ogg page sequence gap: expected {next_sequence}, got {sequence}"
                ));
            }
        }
        let mut segments = vec![0_u8; segment_count];
        std::io::Read::read_exact(&mut reader, &mut segments)
            .map_err(|_| "truncated Ogg segment table".to_string())?;
        let body_len: usize = segments.iter().map(|&value| usize::from(value)).sum();
        let mut body = vec![0_u8; body_len];
        std::io::Read::read_exact(&mut reader, &mut body)
            .map_err(|_| "truncated Ogg page body".to_string())?;
        let mut crc_input = Vec::with_capacity(header.len() + segments.len() + body.len());
        crc_input.extend_from_slice(&header);
        crc_input[22..26].fill(0);
        crc_input.extend_from_slice(&segments);
        crc_input.extend_from_slice(&body);
        if ogg_crc32(&crc_input) != checksum {
            return Err("Ogg page checksum mismatch".into());
        }
        if page_count == 0 && (body.len() < 7 || body[0] != 1 || &body[1..7] != b"vorbis") {
            return Err("first Ogg packet is not a Vorbis identification header".into());
        }
        if flags & 0x04 != 0 {
            if granule == u64::MAX {
                return Err("Ogg end-of-stream page has no granule duration".into());
            }
            saw_eos = true;
            final_granule = Some(granule);
        }
        page_count += 1;
        next_sequence = sequence.wrapping_add(1);
    }
    if !saw_eos {
        return Err("incomplete Ogg stream: missing end-of-stream page".into());
    }
    let granule = final_granule.ok_or("Ogg stream has no final granule")?;
    let container_duration = granule as f64 / f64::from(SAMPLE_RATE);
    let expected = f64::from(expected_duration_s);
    if (container_duration - expected).abs() > DURATION_TOLERANCE_SECONDS {
        return Err(format!(
            "Ogg duration {container_duration:.3}s does not match manifest {expected:.3}s"
        ));
    }

    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(0))
        .map_err(|error| error.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("ogg");
    let mut format = get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| format!("preview probe failed: {error}"))?
        .format;
    let track = format
        .default_track()
        .ok_or("preview container has no audio track")?;
    let track_id = track.id;
    if track.codec_params.codec != CODEC_TYPE_VORBIS {
        return Err("preview is not Ogg Vorbis".into());
    }
    if track.codec_params.sample_rate != Some(SAMPLE_RATE) {
        return Err(format!(
            "preview sample rate {:?} is not {SAMPLE_RATE}",
            track.codec_params.sample_rate
        ));
    }
    if track.codec_params.channels.map(|channels| channels.count()) != Some(2) {
        return Err("preview is not stereo".into());
    }
    let mut decoder = get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|error| format!("preview decoder unavailable: {error}"))?;
    let mut decoded_frames = 0_u64;
    let mut non_silent = false;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(format!("preview container decode error: {error}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(error)) => {
                return Err(format!("preview audio packet decode error: {error}"));
            }
            Err(SymphoniaError::ResetRequired) => {
                return Err("preview stream changed codec parameters".into());
            }
            Err(error) => return Err(format!("preview audio decode error: {error}")),
        };
        let channels = decoded.spec().channels.count();
        if channels != 2 {
            return Err(format!(
                "preview audio packet has {channels} channels, expected stereo"
            ));
        }
        let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        samples.copy_interleaved_ref(decoded);
        let count = samples.samples().len() / channels;
        if count == 0 {
            continue;
        }
        decoded_frames = decoded_frames
            .checked_add(u64::try_from(count).map_err(|_| "preview too long")?)
            .ok_or("preview too long")?;
        for frame in samples.samples().chunks_exact(channels) {
            if !frame[0].is_finite() || !frame[1].is_finite() {
                return Err("preview contains non-finite samples".into());
            }
            if frame[0].abs().max(frame[1].abs()) > SILENCE_PEAK {
                non_silent = true;
            }
        }
    }
    if decoded_frames == 0 {
        return Err("preview decoded no audio frames".into());
    }
    if !non_silent {
        return Err("preview decodes to silence".into());
    }
    let decoded_duration = decoded_frames as f64 / f64::from(SAMPLE_RATE);
    if (decoded_duration - expected).abs() > DURATION_TOLERANCE_SECONDS {
        return Err(format!(
            "decoded duration {decoded_duration:.3}s does not match manifest {expected:.3}s"
        ));
    }
    Ok(())
}

fn ogg_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0_u32;
    for &byte in bytes {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn hash_samples(pcm: &[f32]) -> String {
    let mut hasher = Sha256::new();
    for sample in pcm {
        hasher.update(&sample.to_le_bytes());
    }
    let digest = hasher.finish();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Encode interleaved stereo f32 as Ogg Vorbis at the manifest's target
/// bitrate. The encoder is deterministic; a fixed stream serial keeps the
/// bytes stable across runs.
pub fn encode_ogg(pcm: &[f32], rate: u32) -> Result<Vec<u8>, String> {
    use vorbis_enc::{BitrateManagementStrategy, EncoderBuilder};

    if !pcm.len().is_multiple_of(2) {
        return Err("preview PCM is not stereo".into());
    }
    let rate = NonZeroU32::new(rate).ok_or("preview sample rate is zero")?;
    let channels = NonZeroU8::new(2).ok_or("preview channel count is zero")?;
    let bitrate = NonZeroU32::new(CODEC_BITRATE).ok_or("preview bitrate is zero")?;
    let mut encoder = EncoderBuilder::new(rate, channels, Vec::new())
        .bitrate_management_strategy(BitrateManagementStrategy::Abr {
            average_bitrate: bitrate,
        })
        .stream_serial(0x5255_5354)
        .comment_tag("ENCODER", "Rusty factory preview renderer")
        .build()
        .map_err(|error| format!("Vorbis encoder: {error}"))?;
    let mut left = Vec::with_capacity(4096);
    let mut right = Vec::with_capacity(4096);
    for chunk in pcm.chunks(4096 * 2) {
        left.clear();
        right.clear();
        for frame in chunk.as_chunks::<2>().0 {
            left.push(frame[0]);
            right.push(frame[1]);
        }
        encoder
            .encode_audio_block([&left[..], &right[..]])
            .map_err(|error| format!("Vorbis encode: {error}"))?;
    }
    encoder
        .finish()
        .map_err(|error| format!("Vorbis finish: {error}"))
}

/// Write an encoded preview atomically. The caller writes the manifest only
/// after this returns, so a crash cannot advertise a partial file.
pub fn write_preview_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err(format!("Preview path has no parent: {}", path.display()));
    };
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("Create {}: {error}", parent.display()))?;
    let temporary = path.with_extension(format!("ogg.tmp-{}", std::process::id()));
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| format!("Create {}: {error}", temporary.display()))?;
        file.write_all(bytes)
            .map_err(|error| format!("Write {}: {error}", temporary.display()))?;
        file.sync_all()
            .map_err(|error| format!("Sync {}: {error}", temporary.display()))?;
    }
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("Replace {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_candidates_exclude_unaccepted_catalogue_instruments_with_reasons() {
        let catalogue = RecordedCatalogue::embedded();
        let rejected = catalogue
            .patches()
            .iter()
            .find(|patch| {
                !patch.accepted
                    && patch
                        .reasons
                        .iter()
                        .any(|reason| reason.starts_with("sfz_check"))
            })
            .expect("a non-accepted catalogue row");
        let library = ContentLibrary {
            root: PathBuf::from("/content"),
            packs: vec![
                InstalledPack {
                    dir: PathBuf::from("/content/ganjo"),
                    manifest: daw_core::content::PackManifest {
                        id: "ganjo".into(),
                        name: "Ganjo".into(),
                        instruments: vec![
                            daw_core::content::InstrumentDef {
                                name: "ganjo".into(),
                                sfz: "ganjo.sfz".into(),
                                family: "Guitar".into(),
                                preview_role: String::new(),
                            },
                            daw_core::content::InstrumentDef {
                                name: "not catalogued".into(),
                                sfz: "other.sfz".into(),
                                family: "Guitar".into(),
                                preview_role: String::new(),
                            },
                        ],
                        ..Default::default()
                    },
                    assets: Vec::new(),
                },
                InstalledPack {
                    dir: PathBuf::from("/content/rejected"),
                    manifest: daw_core::content::PackManifest {
                        id: rejected.pack_id.clone(),
                        name: "Rejected".into(),
                        instruments: vec![daw_core::content::InstrumentDef {
                            name: "rejected".into(),
                            sfz: rejected.sfz_path.clone(),
                            family: "Keys".into(),
                            preview_role: String::new(),
                        }],
                        ..Default::default()
                    },
                    assets: Vec::new(),
                },
            ],
            errors: Vec::new(),
        };
        let (candidates, excluded) = content_candidates_report(&library);
        assert_eq!(
            candidates.len(),
            1,
            "{:?}",
            candidates.iter().map(|c| &c.item.id).collect::<Vec<_>>()
        );
        assert_eq!(candidates[0].item.id, "ganjo:instrument:ganjo.sfz");
        assert_eq!(excluded.len(), 2, "{excluded:?}");
        let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
        assert!(
            excluded
                .iter()
                .any(|item| item.id == rejected_id && item.reason.contains("not accepted"))
        );
        assert!(
            excluded
                .iter()
                .any(|item| item.id == "ganjo:instrument:other.sfz"
                    && item.reason.contains("not in the recorded catalogue"))
        );
        let (accepted, accepted_excluded) = accepted_scope_candidates_report(&library);
        assert_eq!(
            accepted.len(),
            1,
            "accepted scope keeps only accepted instruments and kits"
        );
        assert_eq!(accepted_excluded, excluded);
    }

    #[test]
    fn narrow_sfz_ranges_and_velocity_layers_render_audible_previews() {
        let root =
            std::env::temp_dir().join(format!("rusty-preview-narrow-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut wav = hound::WavWriter::create(
            root.join("whistle.wav"),
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for frame in 0..4_800 {
            wav.write_sample(((frame as f32 * 0.1).sin() * 20_000.0) as i16)
                .unwrap();
        }
        wav.finalize().unwrap();
        let sfz = root.join("whistle.sfz");
        std::fs::write(
            &sfz,
            "<region> sample=whistle.wav lokey=60 hikey=61 lovel=100 hivel=110",
        )
        .unwrap();
        let candidate = PreviewCandidate {
            item: PreviewItem {
                role: PreviewRole::Lead,
                ..PreviewItem::default()
            },
            source: PreviewSource::Multisample {
                sfz,
                boundary: root.clone(),
            },
            source_hash: String::new(),
        };
        let lead = render_candidate(&candidate, 48_000);
        let mut percussion = candidate;
        percussion.item.role = PreviewRole::Kit;
        let drums = render_candidate(&percussion, 48_000);
        std::fs::remove_dir_all(&root).unwrap();
        for rendered in [lead.unwrap(), drums.unwrap()] {
            assert_eq!(rendered.duration_s, MUSICAL_PREVIEW_SECONDS);
            assert!(rendered.pcm.iter().any(|sample| sample.abs() > 0.4));
        }
    }

    #[test]
    fn embedded_phrases_cover_every_musical_role_and_last_four_point_eight_seconds() {
        for role in [
            PreviewRole::Lead,
            PreviewRole::Keys,
            PreviewRole::Bass,
            PreviewRole::Kit,
        ] {
            let phrase = phrase_for(role).unwrap();
            assert!(
                (phrase.seconds() - MUSICAL_PREVIEW_SECONDS).abs() < 1.0e-4,
                "{}",
                phrase.id
            );
            assert!(!phrase.notes.is_empty(), "{}", phrase.id);
            for note in &phrase.notes {
                assert!(note.beat >= 0.0 && note.beat < 8.0);
                assert!(note.beats > 0.0);
                assert!(note.velocity > 0);
            }
        }
    }

    #[test]
    fn drum_roles_map_to_real_pads_and_fall_back_only_for_standard_names() {
        let map = vec![
            ("kick".to_string(), 36),
            ("snare".to_string(), 38),
            ("closed hat".to_string(), 42),
            ("tom".to_string(), 45),
            ("tom".to_string(), 47),
            ("tom".to_string(), 50),
            ("crash".to_string(), 49),
        ];
        assert_eq!(drum_note("kick", &map), Some(36));
        assert_eq!(drum_note("closed hat", &map), Some(42));
        assert_eq!(drum_note("low tom", &map), Some(45));
        assert_eq!(drum_note("mid tom", &map), Some(47));
        assert_eq!(drum_note("high tom", &map), Some(50));
        assert_eq!(drum_note("snare", &map), Some(38));
        assert_eq!(drum_note("triangle", &map), None);
        assert_eq!(
            drum_note("open hat", &map),
            Some(46),
            "standard GM fallback"
        );
    }

    #[test]
    fn changed_source_inputs_change_the_fingerprint() {
        let mut candidate = native_candidates()
            .into_iter()
            .find(|candidate| candidate.item.id.contains("Mono Glide"))
            .expect("native fixture");
        let before = candidate.fingerprint();
        candidate.source_hash.push_str("changed");
        assert_ne!(before, candidate.fingerprint());
        assert_eq!(
            candidate.fingerprint(),
            candidate.fingerprint(),
            "the fingerprint is stable for unchanged inputs"
        );
    }

    #[test]
    fn changed_phrase_data_invalidates_preview() {
        let candidate = native_candidates()
            .into_iter()
            .find(|candidate| candidate.item.role.phrase().is_some())
            .expect("musical native preset");
        let data = phrase_data(candidate.item.role);
        assert_eq!(
            candidate.fingerprint(),
            candidate.fingerprint_with_phrase_data(data)
        );
        assert_ne!(
            candidate.fingerprint(),
            candidate.fingerprint_with_phrase_data(&format!("{data} "))
        );
    }

    #[test]
    fn preview_accepts_twenty_byte_pcm_format_chunk() {
        // Keep the original two mono PCM samples and the same-rate control;
        // only the source and byte rates vary across ordinary test cases.
        for (rate, expected_frames) in [(44_100_u32, 3), (48_000, 2), (96_000, 1)] {
            let path = std::env::temp_dir().join(format!(
                "rusty-preview-pcm-{}-{rate}.wav",
                std::process::id()
            ));
            let mut wav = Vec::new();
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&44_u32.to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&20_u32.to_le_bytes());
            wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
            wav.extend_from_slice(&1_u16.to_le_bytes()); // mono
            wav.extend_from_slice(&rate.to_le_bytes());
            wav.extend_from_slice(&(rate * 2).to_le_bytes());
            wav.extend_from_slice(&2_u16.to_le_bytes());
            wav.extend_from_slice(&16_u16.to_le_bytes());
            wav.extend_from_slice(&[0; 4]);
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&4_u32.to_le_bytes());
            wav.extend_from_slice(&[0, 64, 0, 192]);
            std::fs::write(&path, wav).unwrap();
            let ordinary = crate::decode_to_source(&path, 48_000, 0);
            let source = decode_preview_source(&path, 48_000);
            std::fs::remove_file(path).unwrap();

            assert!(
                ordinary.is_err(),
                "{rate} Hz must exercise the compatibility fallback"
            );
            let Source::Samples {
                frames,
                start_frame,
            } = source.unwrap()
            else {
                panic!("expected samples at {rate} Hz")
            };
            assert_eq!(start_frame, 0);
            assert_eq!(frames.len(), expected_frames, "{rate} Hz frame count");
            assert!(
                frames.iter().all(|frame| {
                    frame.left.is_finite() && frame.right.is_finite() && frame.left == frame.right
                }),
                "{rate} Hz finite mono-to-stereo conversion"
            );
            let peak = frames
                .iter()
                .map(|frame| frame.left.abs())
                .fold(0.0_f32, f32::max);
            assert!(
                (0.01..=0.75).contains(&peak),
                "{rate} Hz non-silent, bounded peak {peak}"
            );
            if rate == 48_000 {
                assert!(frames[0].left > 0.4 && frames[1].left < -0.4);
            }
            eprintln!(
                "preview compatibility {rate} -> 48000 Hz: {} frames, peak {peak}",
                frames.len()
            );
        }
    }

    #[test]
    fn a_missing_source_fails_safely_instead_of_rendering_silence() {
        let candidate = PreviewCandidate {
            item: PreviewItem {
                id: "missing:one-shot".into(),
                name: "Missing".into(),
                role: PreviewRole::OneShot,
                kind: "one-shot".into(),
                ..PreviewItem::default()
            },
            source: PreviewSource::Sample {
                path: PathBuf::from("/definitely/not/a/rusty-preview-source.wav"),
            },
            source_hash: "missing".into(),
        };
        assert!(render_candidate(&candidate, 48_000).is_err());
    }

    #[test]
    fn normalization_hits_minus_six_and_rejects_silence() {
        let mut pcm = vec![0.0_f32; 2_000];
        for frame in pcm.as_chunks_mut::<2>().0 {
            frame[0] = 0.25;
            frame[1] = -0.1;
        }
        let rendered = finish(pcm, 48_000, "x".into()).unwrap();
        let measured = 20.0
            * rendered
                .pcm
                .iter()
                .fold(0.0_f32, |peak, s| peak.max(s.abs()))
                .log10();
        assert!((measured - TARGET_PEAK_DBFS).abs() < 0.01, "{measured}");
        assert!(
            finish(vec![0.0; 2_000], 48_000, "x".into())
                .unwrap_err()
                .contains("silence")
        );
    }

    #[test]
    fn strict_preview_verification_rejects_short_and_truncated_members() {
        let directory = std::env::temp_dir().join(format!(
            "rusty-preview-verify-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let tone = |frames: usize| -> Vec<f32> {
            (0..frames)
                .flat_map(|index| {
                    let sample = (index as f32 * 0.05).sin() * 0.4;
                    [sample, sample]
                })
                .collect()
        };
        let full_frames = 48_000 * 48 / 10;
        let full_bytes = encode_ogg(&tone(full_frames), 48_000).unwrap();
        let full_path = directory.join("full.ogg");
        std::fs::write(&full_path, &full_bytes).unwrap();
        verify_preview_audio(&full_path, full_bytes.len() as u64, 4.8)
            .expect("valid deterministic preview passes strict verification");

        let short_frames = 24_000;
        let short_bytes = encode_ogg(&tone(short_frames), 48_000).unwrap();
        let short_path = directory.join("short.ogg");
        std::fs::write(&short_path, &short_bytes).unwrap();
        let error = verify_preview_audio(&short_path, full_bytes.len() as u64, 4.8).unwrap_err();
        assert!(error.contains("encoded size"), "{error}");
        let error = verify_preview_audio(&short_path, short_bytes.len() as u64, 4.8).unwrap_err();
        assert!(error.contains("duration"), "{error}");

        let truncated = &full_bytes[..full_bytes.len() - 20];
        let truncated_path = directory.join("truncated.ogg");
        std::fs::write(&truncated_path, truncated).unwrap();
        let error = verify_preview_audio(&truncated_path, truncated.len() as u64, 4.8).unwrap_err();
        assert!(
            error.contains("truncated")
                || error.contains("incomplete")
                || error.contains("checksum"),
            "{error}"
        );

        let not_ogg = b"not an Ogg Vorbis preview or a valid Ogg page";
        let bad_path = directory.join("bad.ogg");
        std::fs::write(&bad_path, not_ogg).unwrap();
        let error = verify_preview_audio(&bad_path, not_ogg.len() as u64, 4.8).unwrap_err();
        assert!(error.contains("OggS"), "{error}");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn ogg_encoding_is_byte_deterministic_and_decodes() {
        let rate = 48_000;
        let pcm: Vec<f32> = (0..rate as usize)
            .flat_map(|index| {
                let sample = (index as f32 * 0.031).sin() * 0.4;
                [sample, sample]
            })
            .collect();
        let first = encode_ogg(&pcm, rate).unwrap();
        let second = encode_ogg(&pcm, rate).unwrap();
        assert_eq!(first, second, "the fixed serial should make bytes stable");
        assert_eq!(&first[..4], b"OggS");
        let directory = std::env::temp_dir().join(format!(
            "rusty-preview-encode-{}-{}",
            std::process::id(),
            first.len()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("tone.ogg");
        std::fs::write(&path, &first).unwrap();
        let decoded = crate::decode_to_source(&path, rate, 0).unwrap();
        let _ = std::fs::remove_dir_all(&directory);
        let Source::Samples { frames, .. } = decoded else {
            panic!("decoded preview was not samples");
        };
        assert!(
            frames.len() > rate as usize,
            "decoded {} frames",
            frames.len()
        );
        let peak = frames
            .iter()
            .fold(0.0_f32, |peak, f| peak.max(f.left.abs()).max(f.right.abs()));
        assert!(peak > 0.1, "decoded peak {peak}");
    }
}
