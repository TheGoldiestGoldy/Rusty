// SPDX-License-Identifier: GPL-3.0-or-later
// Non-realtime full arrangement mixdown through the playback engine
// (`daw_engine::render_offline`), streamed to a WAV on its own thread,
// without using an audio hardware output or changing user audio routing.

use super::*;

/// Longest mix a 32-bit float stereo WAV can hold (its data size is a
/// 32-bit byte count): about 3 hours 6 minutes at 48 kHz.
pub(super) const MAX_WAV_FRAMES: u64 = (u32::MAX as u64 - 44) / 8;
/// CLAP encodes an infinite tail as i32::MAX samples; VST3 hosts commonly use
/// the same sentinel. An unbounded bounce is rejected explicitly.
const INFINITE_PLUGIN_TAIL: u32 = i32::MAX as u32;

pub(super) struct PluginExportGraph {
    pub(super) graph: daw_engine::AudioGraph,
    pub(super) runtimes: HashMap<u64, LivePluginRuntime>,
    pub(super) latency_frames: u64,
    pub(super) tail_frames: u64,
}

pub(super) fn discard_plugin_export(compiled: PluginExportGraph) {
    drop(compiled.graph);
    let _ = finish_offline_plugins(compiled.runtimes);
}

fn plugin_export_span_with(
    project: &Project,
    mut reported: impl FnMut(u64, usize) -> Option<(u32, u32)>,
    mut rack_span: impl FnMut(&Track) -> Result<(u64, u64), String>,
) -> Result<(u64, u64), String> {
    let mut chains = HashMap::<u64, (u64, u64)>::new();
    for track in &project.tracks {
        if track.frozen.is_some() {
            continue;
        }
        let (mut latency, mut tail) = rack_span(track)?;
        for (index, insert) in track.live_inserts.iter().enumerate() {
            if !insert.enabled {
                continue;
            }
            let Some((reported_latency, reported_tail)) = reported(track.id, index) else {
                return Err(format!(
                    "offline export did not create plug-in {} on '{}'",
                    index + 1,
                    track.name
                ));
            };
            if reported_tail >= INFINITE_PLUGIN_TAIL {
                return Err(format!(
                    "plug-in {} on '{}' reports an infinite tail; bypass or print it before export",
                    index + 1,
                    track.name
                ));
            }
            latency = latency
                .checked_add(
                    daw_engine::live_plugin::LIVE_DELAY as u64 + u64::from(reported_latency),
                )
                .ok_or("plug-in latency sum overflow")?;
            tail = tail
                .checked_add(u64::from(reported_tail))
                .ok_or("plug-in tail sum overflow")?;
        }
        chains.insert(track.id, (latency, tail));
    }

    let mut longest = (0_u64, 0_u64);
    for track in &project.tracks {
        let mut path = chains.get(&track.id).copied().unwrap_or_default();
        for group in project.group_ancestors(track) {
            let group_path = chains.get(&group.id).copied().unwrap_or_default();
            path.0 = path
                .0
                .checked_add(group_path.0)
                .ok_or("plug-in latency path overflow")?;
            path.1 = path
                .1
                .checked_add(group_path.1)
                .ok_or("plug-in tail path overflow")?;
        }
        longest.0 = longest.0.max(path.0);
        longest.1 = longest.1.max(path.1);
    }
    Ok(longest)
}

fn plugin_export_span(
    project: &Project,
    runtimes: &HashMap<u64, LivePluginRuntime>,
) -> Result<(u64, u64), String> {
    plugin_export_span_with(
        project,
        |track, index| {
            runtimes
                .values()
                .find(|runtime| {
                    runtime.track == track && runtime.rack_uid.is_none() && runtime.slot == index
                })
                .map(|runtime| {
                    (
                        runtime.control.latency_samples(),
                        runtime.control.tail_samples(),
                    )
                })
        },
        |track| {
            let mut span = (0, 0);
            for rack in &track.racks {
                let branch = rack_plugin_export_span(track, rack, runtimes)?;
                span = add_plugin_spans(span, branch)?;
            }
            Ok(span)
        },
    )
}

fn add_plugin_spans(a: (u64, u64), b: (u64, u64)) -> Result<(u64, u64), String> {
    Ok((
        a.0.checked_add(b.0)
            .ok_or("plug-in latency path overflow")?,
        a.1.checked_add(b.1).ok_or("plug-in tail path overflow")?,
    ))
}

fn rack_plugin_export_span(
    track: &Track,
    rack: &DeviceRack,
    runtimes: &HashMap<u64, LivePluginRuntime>,
) -> Result<(u64, u64), String> {
    let mut longest = (0, 0);
    for chain in &rack.chains {
        let mut span = match &chain.instrument {
            Some(RackInstrument::Rack(nested)) => rack_plugin_export_span(track, nested, runtimes)?,
            Some(RackInstrument::Plugin(insert)) => {
                rack_insert_export_span(track, insert, runtimes)?
            }
            _ => (0, 0),
        };
        for device in &chain.devices {
            let path = match device {
                RackDevice::Rack(nested) => rack_plugin_export_span(track, nested, runtimes)?,
                RackDevice::Plugin(insert) => rack_insert_export_span(track, insert, runtimes)?,
                RackDevice::Builtin(_) => continue,
            };
            span = add_plugin_spans(span, path)?;
        }
        longest = (longest.0.max(span.0), longest.1.max(span.1));
    }
    Ok(longest)
}

fn rack_insert_export_span(
    track: &Track,
    insert: &ClapLiveInsert,
    runtimes: &HashMap<u64, LivePluginRuntime>,
) -> Result<(u64, u64), String> {
    if !insert.enabled {
        return Ok((0, 0));
    }
    let runtime = runtimes
        .values()
        .find(|runtime| runtime.track == track.id && runtime.rack_uid == Some(insert.uid))
        .ok_or_else(|| {
            format!(
                "offline export did not create rack plug-in {} on '{}'",
                insert.uid, track.name
            )
        })?;
    let tail = runtime.control.tail_samples();
    if tail >= INFINITE_PLUGIN_TAIL {
        return Err(format!(
            "rack plug-in {} on '{}' reports an infinite tail; bypass or print it before export",
            insert.uid, track.name
        ));
    }
    Ok((
        daw_engine::live_plugin::LIVE_DELAY as u64 + u64::from(runtime.control.latency_samples()),
        u64::from(tail),
    ))
}

pub(super) fn finish_offline_plugins(
    runtimes: HashMap<u64, LivePluginRuntime>,
) -> Result<(), String> {
    let mut failures = Vec::new();
    for runtime in runtimes.into_values() {
        let track = runtime.track;
        let missed = runtime.missed_blocks;
        let class_id = runtime.class_id;
        if runtime.bridge.join().is_err() {
            failures.push(format!("track {track}, {class_id}: worker thread panicked"));
            continue;
        }
        let missed = missed.load(Ordering::Relaxed);
        if missed != 0 {
            failures.push(format!(
                "track {track}, {class_id}: {missed} offline block(s) missed"
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Offline plug-in processing failed: {}",
            failures.join("; ")
        ))
    }
}

/// Render the Arrangement through the playback engine (same sequencer,
/// automation, controller lanes and output clamp as playing it) and stream
/// it to a 32-bit float WAV. The metronome is muted. Returns the peak.
#[cfg(test)]
pub(super) fn render_mix_to_wav(
    graph: daw_engine::AudioGraph,
    schedule: &ArrangementSchedule,
    frames: u64,
    path: &Path,
    sample_rate: u32,
) -> Result<f32, String> {
    render_mix_to_wav_compensated(
        graph,
        schedule,
        frames,
        0,
        path,
        sample_rate,
        HashMap::new(),
    )
}

#[cfg(test)]
pub(super) fn render_mix_to_wav_compensated(
    graph: daw_engine::AudioGraph,
    schedule: &ArrangementSchedule,
    output_frames: u64,
    latency_frames: u64,
    path: &Path,
    sample_rate: u32,
    runtimes: HashMap<u64, LivePluginRuntime>,
) -> Result<f32, String> {
    if output_frames > MAX_WAV_FRAMES {
        discard_plugin_export(PluginExportGraph {
            graph,
            runtimes,
            latency_frames,
            tail_frames: 0,
        });
        return Err(format!(
            "a wav file holds at most {} minutes at {sample_rate} Hz",
            MAX_WAV_FRAMES / u64::from(sample_rate) / 60
        ));
    }
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav =
        hound::WavWriter::create(path, spec).map_err(|e| format!("open mix export: {e}"))?;
    let compiled = PluginExportGraph {
        graph,
        runtimes,
        latency_frames,
        tail_frames: 0,
    };
    let peak = match stream_export(compiled, schedule, 0, output_frames, false, |samples| {
        samples
            .iter()
            .try_for_each(|&sample| wav.write_sample(sample))
            .map_err(|e| format!("write mix: {e}"))
    }) {
        Ok(peak) => peak,
        Err(error) => {
            drop(wav);
            let _ = fs::remove_file(path);
            return Err(error);
        }
    };
    wav.finalize().map_err(|e| format!("finish mix wav: {e}"))?;
    Ok(peak)
}

pub(super) fn stream_export(
    compiled: PluginExportGraph,
    schedule: &ArrangementSchedule,
    start_frame: u64,
    output_frames: u64,
    unclamped: bool,
    mut write: impl FnMut(&[f32]) -> Result<(), String>,
) -> Result<f32, String> {
    stream_export_observed(
        compiled,
        schedule,
        start_frame,
        output_frames,
        unclamped,
        |samples, _| write(samples),
    )
}

/// Mastering verification observes only the graph that produced this output.
pub(super) fn stream_export_observed(
    compiled: PluginExportGraph,
    schedule: &ArrangementSchedule,
    start_frame: u64,
    output_frames: u64,
    unclamped: bool,
    write: impl FnMut(&[f32], Option<&daw_engine::AudioGraph>) -> Result<(), String>,
) -> Result<f32, String> {
    stream_export_observed_with_mode(
        compiled,
        schedule,
        start_frame,
        output_frames,
        unclamped,
        false,
        write,
    )
}

/// Mastering verification variant that keeps non-finite graph samples intact
/// until the MF02 validity scan sees them. It is never used for user exports.
pub(super) fn stream_export_observed_raw(
    compiled: PluginExportGraph,
    schedule: &ArrangementSchedule,
    start_frame: u64,
    output_frames: u64,
    unclamped: bool,
    write: impl FnMut(&[f32], Option<&daw_engine::AudioGraph>) -> Result<(), String>,
) -> Result<f32, String> {
    stream_export_observed_with_mode(
        compiled,
        schedule,
        start_frame,
        output_frames,
        unclamped,
        true,
        write,
    )
}

fn stream_export_observed_with_mode(
    mut compiled: PluginExportGraph,
    schedule: &ArrangementSchedule,
    start_frame: u64,
    output_frames: u64,
    unclamped: bool,
    preserve_nonfinite: bool,
    mut write: impl FnMut(&[f32], Option<&daw_engine::AudioGraph>) -> Result<(), String>,
) -> Result<f32, String> {
    let Some(skip_frames) = start_frame.checked_add(compiled.latency_frames) else {
        discard_plugin_export(compiled);
        return Err("export offset overflow".into());
    };
    let Some(render_frames) = skip_frames.checked_add(output_frames) else {
        discard_plugin_export(compiled);
        return Err("export render length overflow".into());
    };
    if output_frames == 0 {
        discard_plugin_export(compiled);
        return Err("nothing to export".into());
    }
    compiled
        .graph
        .set_sequencer(ArrangementSequencer::new(schedule));
    let metronome_off = [EngineCommand::SetGain {
        node: METRONOME_ID,
        gain: 0.0,
    }];
    if compiled.graph.has_live_latency() {
        let mut peak = 0.0_f32;
        let render = if preserve_nonfinite {
            daw_engine::offline::render_offline_aligned_observed_raw(
                compiled.graph,
                start_frame..start_frame + output_frames,
                &metronome_off,
                !unclamped,
                |samples, graph| {
                    peak = samples
                        .iter()
                        .fold(peak, |current, sample| current.max(sample.abs()));
                    write(samples, graph)
                },
            )
        } else {
            daw_engine::offline::render_offline_aligned_observed(
                compiled.graph,
                start_frame..start_frame + output_frames,
                &metronome_off,
                !unclamped,
                |samples, graph| {
                    peak = samples
                        .iter()
                        .fold(peak, |current, sample| current.max(sample.abs()));
                    write(samples, graph)
                },
            )
        };
        let workers = finish_offline_plugins(compiled.runtimes);
        render.map_err(|error| error.to_string())?;
        workers?;
        return Ok(peak);
    }
    let mut skipped = 0;
    let mut written = 0;
    let mut peak = 0.0_f32;
    let consume = |chunk: &[f32], graph: &daw_engine::AudioGraph| {
        let chunk_frames = (chunk.len() / 2) as u64;
        let skip = skip_frames.saturating_sub(skipped).min(chunk_frames);
        skipped += skip;
        let take = (chunk_frames - skip).min(output_frames - written);
        let samples = &chunk[(skip * 2) as usize..((skip + take) * 2) as usize];
        if !samples.is_empty() {
            peak = samples
                .iter()
                .fold(peak, |current, sample| current.max(sample.abs()));
            written += take;
        }
        write(samples, Some(graph))
    };
    let render = if preserve_nonfinite {
        daw_engine::offline::render_offline_observed_raw(
            compiled.graph,
            render_frames,
            &metronome_off,
            !unclamped,
            consume,
        )
    } else {
        daw_engine::offline::render_offline_observed(
            compiled.graph,
            render_frames,
            &metronome_off,
            !unclamped,
            consume,
        )
    };
    let workers = finish_offline_plugins(compiled.runtimes);
    render.map_err(|error| error.to_string())?;
    workers?;
    if written != output_frames {
        return Err(format!(
            "export wrote {written} frames instead of {output_frames}"
        ));
    }
    Ok(peak)
}

impl Studio {
    pub(super) fn compiled_plugin_export_graph(&mut self) -> Result<PluginExportGraph, String> {
        self.compiled_plugin_export_channel(None)
    }

    pub(super) fn compiled_plugin_export_channel(
        &mut self,
        channel: Option<u64>,
    ) -> Result<PluginExportGraph, String> {
        if let Some(instrument) = self
            .project
            .tracks
            .iter()
            .filter(|track| {
                track.kind == TrackKind::Midi
                    && track.frozen.is_none()
                    && !track.live_clap().is_some_and(|insert| insert.enabled)
            })
            .filter_map(|track| track.instrument.as_ref())
            .find(|instrument| {
                instrument.native_device().is_none()
                    && !self.soundfont_library.is_loaded(&instrument.bank)
            })
        {
            return Err(format!(
                "arrangement export needs the assigned soundfont bank: {}",
                instrument.bank
            ));
        }
        // Keep playback's workers and state handles intact. The export graph
        // gets a completely separate set of fresh child processes.
        let playback_runtimes = std::mem::take(&mut self.live_plugin_runtimes);
        let playback_controls = std::mem::take(&mut self.live_plugin_controls);
        let playback_errors = std::mem::take(&mut self.live_plugin_errors);
        // The values that this copy of the song carries beside its states.
        let playback_values = std::mem::take(&mut self.plugin_starts.kept);
        let values = std::mem::take(&mut self.project.pending_plugin_values);
        self.plugin_starts.kept.restore(values);
        let compiled = self.compiled_export_routing(PluginGraphMode::Offline, false, channel);
        self.plugin_starts.kept = playback_values;
        let runtimes = std::mem::take(&mut self.live_plugin_runtimes);
        self.live_plugin_runtimes = playback_runtimes;
        self.live_plugin_controls = playback_controls;
        self.live_plugin_errors = playback_errors;

        let graph = match compiled {
            Ok(graph) => graph,
            Err(err) => {
                // Every effect was dropped with the failed builder, so its
                // worker observes stop and can be joined without leaking a
                // third-party process.
                let _ = finish_offline_plugins(runtimes);
                return Err(err);
            }
        };
        let (latency_frames, tail_frames) = match plugin_export_span(&self.project, &runtimes) {
            Ok(span) => span,
            Err(err) => {
                drop(graph);
                let _ = finish_offline_plugins(runtimes);
                return Err(err);
            }
        };
        // The compiled path includes native delay and plug-in PDC across
        // parallel branches, groups and the master. Always trim that delay
        // once, even when a gate is bypassed or has zero lookahead.
        let latency_frames = graph
            .node_output_latency(MASTER_ID)
            .unwrap_or_default()
            .max(latency_frames);
        let tail_frames = tail_frames
            .saturating_add(graph.native_spatial_tail_frames())
            .saturating_add(ladder_automation_tail(
                &self.project,
                self.sample_rate,
                channel,
            ));
        Ok(PluginExportGraph {
            graph,
            runtimes,
            latency_frames,
            tail_frames,
        })
    }
}

fn export_lanes(track: &Track) -> impl Iterator<Item = &daw_core::AutomationLane> {
    let clips = track
        .clips
        .iter()
        .flat_map(|clip| clip.envelopes.iter().map(|e| &e.lane));
    track
        .automation
        .iter()
        .chain(clips)
        .filter(|lane| lane.enabled && !lane.points.is_empty())
}

// A nested group, input tap or automated send can carry the synth even if the
// selected strip has no instrument itself.
fn channel_inputs(project: &Project) -> HashMap<u64, Vec<u64>> {
    let mut inputs = HashMap::<u64, Vec<u64>>::new();
    for track in &project.tracks {
        if let Some(group) = track.group_id {
            inputs.entry(group).or_default().push(track.id);
        }
        if let Some(AudioInputTap::Track { track_id, .. }) = track.input_tap {
            inputs.entry(track.id).or_default().push(track_id);
        }
        for send in &track.sends {
            if send.level > 0. {
                inputs.entry(send.return_id).or_default().push(track.id);
            }
        }
        for lane in export_lanes(track) {
            if let AutomationTarget::Send { return_id } = lane.target {
                inputs.entry(return_id).or_default().push(track.id);
            }
        }
    }
    inputs
}

/// `pending` and every channel that feeds them.
fn upstream(inputs: &HashMap<u64, Vec<u64>>, mut pending: Vec<u64>) -> HashSet<u64> {
    let mut sources = HashSet::new();
    while let Some(id) = pending.pop() {
        if sources.insert(id)
            && let Some(incoming) = inputs.get(&id)
        {
            pending.extend(incoming);
        }
    }
    sources
}

fn stem_sources(project: &Project, channel: u64) -> HashSet<u64> {
    upstream(&channel_inputs(project), vec![channel])
}

/// The channels that can be heard in a stem of `channel`, or in the mix. A muted
/// one can be: through a send, an input tap, a drum pad or as a sidechain key.
pub(super) fn sounding_channels(project: &Project, channel: Option<u64>) -> HashSet<u64> {
    let mut inputs = channel_inputs(project);
    for track in &project.tracks {
        // Every key that is set, also one the graph leaves out: asking one
        // plug-in too many costs a moment, one too few an older sound.
        let mut key = |set: &Option<daw_core::model::SidechainConfig>| {
            if let Some(set) = set {
                inputs.entry(track.id).or_default().push(set.source_track);
            }
        };
        track
            .effects
            .iter()
            .for_each(|effect| key(&effect.sidechain));
        track
            .live_inserts
            .iter()
            .for_each(|insert| key(&insert.sidechain));
        for rack in &track.racks {
            rack.visit_audio_effects(&mut |effect| key(&effect.sidechain));
            rack.visit_plugins(&mut |insert, _instrument| key(&insert.sidechain));
        }
        project.has_drum_pad_output(track, |bus| {
            inputs.entry(bus).or_default().push(track.id);
            false
        });
    }
    let heard = match channel {
        Some(channel) => vec![channel],
        None => {
            let audible = project.tracks.iter().filter(|t| project.track_audible(t));
            audible.map(|track| track.id).collect()
        }
    };
    upstream(&inputs, heard)
}

/// The graph already reserves the manual patch tail. Reserve the largest
/// possible increase on any parallel path. Track and clip curves interpolate
/// within their endpoints. Include inverted macro ranges in nested racks.
fn ladder_automation_tail(project: &Project, rate: u32, channel: Option<u64>) -> u64 {
    use daw_core::native_params::ladder::tail_seconds;
    fn macros(
        rack: &DeviceRack,
        track: &Track,
        uid: u64,
        manual: &mut [f32],
        automated: &mut [Option<f32>],
    ) {
        for child in rack.nested_racks() {
            macros(child, track, uid, manual, automated);
        }
        for (index, control) in rack.macros.iter().enumerate() {
            if control.mappings.is_empty() {
                continue;
            }
            let target = AutomationTarget::DeviceParam {
                device_uid: rack.uid,
                param: index as u16,
            };
            let (mut lo, mut hi) = (control.value, control.value);
            for lane in export_lanes(track).filter(|l| l.target == target) {
                for point in &lane.points {
                    lo = lo.min(point.value);
                    hi = hi.max(point.value);
                }
            }
            for m in rack.macro_destinations(index as u16) {
                if let MacroTarget::Native { uid: id, param } = m.target
                    && id == uid
                    && let Some(value) = manual.get_mut(usize::from(param))
                {
                    *value = m.map(control.value);
                    if lo != hi {
                        let peak = m.map(lo).max(m.map(hi));
                        let max = &mut automated[usize::from(param)];
                        *max = Some(max.map_or(peak, |v| v.max(peak)));
                    }
                }
            }
        }
    }
    let sources = channel.map(|id| stem_sources(project, id));
    let mut extra = 0_f32;
    for track in &project.tracks {
        if track.frozen.is_some() || sources.as_ref().is_some_and(|ids| !ids.contains(&track.id)) {
            continue;
        }
        let mut check = |instrument: &BuiltinInstrument| {
            if instrument.bank != daw_core::LDR3_BANK {
                return;
            }
            let mut values = native_values_for(instrument, BuiltinKind::Ladder);
            let mut mapped_peaks = vec![None; values.len()];
            for rack in &track.racks {
                macros(rack, track, instrument.uid, &mut values, &mut mapped_peaks);
            }
            // The graph applies saved macro values before reporting its tail.
            let before = tail_seconds(&values);
            for (value, peak) in values.iter_mut().zip(mapped_peaks) {
                if let Some(peak) = peak {
                    *value = value.max(peak);
                }
            }
            for lane in export_lanes(track) {
                if let AutomationTarget::DeviceParam { device_uid, param } = lane.target
                    && device_uid == instrument.uid
                    && let Some(v) = values.get_mut(usize::from(param))
                {
                    for point in &lane.points {
                        *v = v.max(point.value);
                    }
                }
            }
            extra = extra.max(tail_seconds(&values) - before);
        };
        if let Some(instrument) = &track.instrument {
            check(instrument);
        }
        for rack in &track.racks {
            rack.visit_native_instruments(&mut check);
        }
    }
    (extra * rate as f32).ceil() as u64
}

#[cfg(test)]
#[path = "studio_export_tests.rs"]
mod export_tests;

#[test]
fn legacy_sixteen_pad_song_renders() {
    // The same old project and export probe run on upstream and the candidate.
    let bytes = include_bytes!("test_data/legacy-sixteen.rusty");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = daw_core::migrate::load_project_bytes(bytes)
        .unwrap()
        .project;
    let schedule = studio.compiled_arrangement_schedule();
    let frames = studio.tick_to_frame(8 * PPQ);
    let mut pcm = Vec::new();
    stream_export(
        studio.compiled_plugin_export_graph().unwrap(),
        &schedule,
        0,
        frames,
        false,
        |block| {
            pcm.extend_from_slice(block);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(pcm.len(), frames as usize * 2);
    assert!(pcm.iter().any(|sample| sample.abs() > 0.02));
    if let Some(path) = std::env::var_os("RUSTY_LEGACY_PCM") {
        let bytes: Vec<u8> = pcm
            .iter()
            .flat_map(|sample| sample.to_bits().to_le_bytes())
            .collect();
        std::fs::write(path, bytes).unwrap();
    }
    let mut graph = studio.compiled_graph_with_live(true).unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&schedule));
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    controller
        .immediate(EngineCommand::SetGain {
            node: METRONOME_ID,
            gain: 0.0,
        })
        .unwrap();
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut block = [0.0; 256];
    for expected in pcm.chunks(block.len()) {
        engine.process_interleaved(&mut block[..expected.len()], 2);
        assert!(
            block
                .iter()
                .zip(expected)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }
}

#[test]
fn drum_pad_output_survives_editor_assignment_save_and_reopen() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project =
        daw_core::migrate::load_project_bytes(include_bytes!("test_data/legacy-sixteen.rusty"))
            .unwrap()
            .project;
    let track = studio.project.tracks[0].id;
    studio.next_id = 100;
    studio.set_drum_pad_output(track, DrumBank::A, 1, PadOutputChoice::NewTrack);
    let id = 100;
    let render = |studio: &mut Studio| {
        let mut samples = Vec::new();
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_plugin_export_graph().unwrap();
        stream_export(graph, &schedule, 0, 100_000, false, |pcm| {
            samples.extend_from_slice(pcm);
            Ok(())
        })
        .unwrap();
        samples
    };
    studio.project.track_mut(id).unwrap().volume = 0.25;
    let before = render(&mut studio);
    let saved = daw_core::migrate::project_to_json(&studio.project, false).unwrap();
    studio.project = daw_core::migrate::load_project_bytes(&saved)
        .unwrap()
        .project;
    let rack = studio.project.tracks[0]
        .instrument
        .as_ref()
        .unwrap()
        .drum_rack
        .as_ref()
        .unwrap();
    assert_eq!(rack.output_track(DrumBank::A, 1), Some(id));
    assert_eq!(render(&mut studio), before);
    studio.project.track_mut(id).unwrap().volume = 0.0;
    assert_ne!(
        render(&mut studio),
        before,
        "the assigned strip controls the pad"
    );
    studio.remove_tracks(&[id]);
    let rack = studio.project.tracks[0]
        .instrument
        .as_ref()
        .unwrap()
        .drum_rack
        .as_ref()
        .unwrap();
    assert_eq!(rack.output_track(DrumBank::A, 1), None);
}

#[test]
fn member_channel_expression_matches_playback_and_export() {
    use daw_core::model::{NoteExpression, NoteExpressionPoint};
    use daw_core::{
        BuiltinInstrument, Clip, ClipKind, MidiClip, MidiNote, MusicalTime, PPQ, Project, Tempo,
        Track, TrackKind,
    };
    use daw_engine::native::NativeKind;

    let make_studio = |channel1_bend: u16, channel2_bend: u16| {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("MPE export", Tempo::from_bpm(120.0).unwrap());
        studio.project.metronome_enabled = false;
        let mut track = Track::new(1, "MPE Poly", TrackKind::Midi);
        let mut values = NativeKind::Poly.default_values();
        values[3] = 0.0;
        track.instrument = Some(BuiltinInstrument::native(
            NativeKind::Poly.bank(),
            NativeKind::Poly.presets()[0].name,
            values,
        ));
        track.pitch_bend_range = 12;
        let make_note = |channel, bend| MidiNote {
            expression: Some(NoteExpression {
                channel: Some(channel),
                pitch: vec![
                    NoteExpressionPoint {
                        tick: 0,
                        value: 8192,
                    },
                    NoteExpressionPoint {
                        tick: PPQ / 2,
                        value: bend,
                    },
                ],
                pressure: vec![
                    NoteExpressionPoint { tick: 0, value: 40 },
                    NoteExpressionPoint {
                        tick: PPQ / 2,
                        value: 90,
                    },
                ],
                timbre: vec![
                    NoteExpressionPoint { tick: 0, value: 64 },
                    NoteExpressionPoint {
                        tick: PPQ / 2,
                        value: 100,
                    },
                ],
            }),
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            velocity: 100,
            muted: false,
        };
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(2 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![
                make_note(1, channel1_bend),
                make_note(2, channel2_bend),
            ])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio
    };
    let render = |studio: &mut Studio, frames: u64| -> (Vec<f32>, Vec<f32>) {
        let schedule = studio.compiled_arrangement_schedule();
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        let latency = graph.node_output_latency(MASTER_ID).unwrap_or(0);
        let offline = studio.compiled_plugin_export_graph().unwrap();
        assert_eq!(offline.latency_frames, latency);
        let mut exported = Vec::new();
        stream_export(offline, &schedule, 0, frames, false, |samples| {
            exported.extend_from_slice(samples);
            Ok(())
        })
        .unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain {
                node: METRONOME_ID,
                gain: 0.0,
            })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let skip = latency as usize * 2;
        let mut played = Vec::new();
        let mut buffer = [0.0_f32; 314];
        while played.len() < exported.len() + skip {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(skip + exported.len());
        (exported, played[skip..].to_vec())
    };
    let frames = 48_000;
    let mut baseline = make_studio(8192, 8192);
    let (baseline_exported, baseline_played) = render(&mut baseline, frames);
    assert_eq!(baseline_exported, baseline_played);
    assert!(baseline_exported.iter().any(|sample| sample.abs() > 0.001));
    for (first, second) in [(12_000, 8192), (8192, 12_000), (4000, 14_000)] {
        let mut studio = make_studio(first, second);
        let (exported, played) = render(&mut studio, frames);
        assert_eq!(
            exported, played,
            "replay and export agree for {first}/{second}"
        );
        assert_ne!(
            exported, baseline_exported,
            "member channels are audible and isolated"
        );
    }
}
