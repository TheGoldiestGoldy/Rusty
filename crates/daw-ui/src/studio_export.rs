// SPDX-License-Identifier: GPL-3.0-or-later
// Non-realtime full arrangement mixdown through the playback engine
// (`daw_engine::render_offline`), streamed to a WAV on its own thread,
// without using an audio hardware output or changing user audio routing.
use std::sync::mpsc as export_mpsc;

/// Longest mix a 32-bit float stereo WAV can hold (its data size is a
/// 32-bit byte count): about 3 hours 6 minutes at 48 kHz.
const MAX_WAV_FRAMES: u64 = (u32::MAX as u64 - 44) / 8;
/// CLAP encodes an infinite tail as i32::MAX samples; VST3 hosts commonly use
/// the same sentinel. An unbounded bounce is rejected explicitly.
const INFINITE_PLUGIN_TAIL: u32 = i32::MAX as u32;

struct PluginExportGraph {
    graph: daw_engine::AudioGraph,
    runtimes: HashMap<u64, LivePluginRuntime>,
    latency_frames: u64,
    tail_frames: u64,
}

fn discard_plugin_export(compiled: PluginExportGraph) {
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
        if track.frozen.is_some() { continue; }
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
                    daw_engine::live_plugin::LIVE_DELAY as u64
                        + u64::from(reported_latency),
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
            path.0 = path.0.checked_add(group_path.0).ok_or("plug-in latency path overflow")?;
            path.1 = path.1.checked_add(group_path.1).ok_or("plug-in tail path overflow")?;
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
            runtimes.values().find(|runtime| {
                runtime.track == track && runtime.rack_uid.is_none() && runtime.slot == index
            }).map(|runtime| (runtime.control.latency_samples(), runtime.control.tail_samples()))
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
        a.0.checked_add(b.0).ok_or("plug-in latency path overflow")?,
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
            Some(RackInstrument::Plugin(insert)) => rack_insert_export_span(track, insert, runtimes)?,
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
    let runtime = runtimes.values().find(|runtime| {
        runtime.track == track.id && runtime.rack_uid == Some(insert.uid)
    }).ok_or_else(|| format!("offline export did not create rack plug-in {} on '{}'", insert.uid, track.name))?;
    let tail = runtime.control.tail_samples();
    if tail >= INFINITE_PLUGIN_TAIL {
        return Err(format!("rack plug-in {} on '{}' reports an infinite tail; bypass or print it before export", insert.uid, track.name));
    }
    Ok((
        daw_engine::live_plugin::LIVE_DELAY as u64 + u64::from(runtime.control.latency_samples()),
        u64::from(tail),
    ))
}

fn finish_offline_plugins(runtimes: HashMap<u64, LivePluginRuntime>) -> Result<(), String> {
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
        Err(format!("Offline plug-in processing failed: {}", failures.join("; ")))
    }
}

/// Render the Arrangement through the playback engine (same sequencer,
/// automation, controller lanes and output clamp as playing it) and stream
/// it to a 32-bit float WAV. The metronome is muted. Returns the peak.
#[cfg(test)]
fn render_mix_to_wav(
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
fn render_mix_to_wav_compensated(
    graph: daw_engine::AudioGraph,
    schedule: &ArrangementSchedule,
    output_frames: u64,
    latency_frames: u64,
    path: &Path,
    sample_rate: u32,
    runtimes: HashMap<u64, LivePluginRuntime>,
) -> Result<f32, String> {
    if output_frames > MAX_WAV_FRAMES {
        discard_plugin_export(PluginExportGraph { graph, runtimes, latency_frames, tail_frames: 0 });
        return Err(format!("a wav file holds at most {} minutes at {sample_rate} Hz", MAX_WAV_FRAMES / u64::from(sample_rate) / 60));
    }
    let spec = hound::WavSpec {
        channels: 2, sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(path, spec)
        .map_err(|e| format!("open mix export: {e}"))?;
    let compiled = PluginExportGraph { graph, runtimes, latency_frames, tail_frames: 0 };
    let peak = match stream_export(compiled, schedule, 0, output_frames, false, |samples| {
        samples.iter().try_for_each(|&sample| wav.write_sample(sample))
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

fn stream_export(
    mut compiled: PluginExportGraph,
    schedule: &ArrangementSchedule,
    start_frame: u64,
    output_frames: u64,
    unclamped: bool,
    mut write: impl FnMut(&[f32]) -> Result<(), String>,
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
    compiled.graph.set_sequencer(ArrangementSequencer::new(schedule));
    let metronome_off = [EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }];
    if compiled.graph.has_live_latency() {
        let mut peak = 0.0_f32;
        let render = daw_engine::offline::render_offline_aligned(
            compiled.graph,
            start_frame..start_frame + output_frames,
            &metronome_off,
            !unclamped,
            |samples| {
                peak = samples.iter().fold(peak, |current, sample| current.max(sample.abs()));
                write(samples)
            },
        );
        let workers = finish_offline_plugins(compiled.runtimes);
        render.map_err(|error| error.to_string())?;
        workers?;
        return Ok(peak);
    }
    let mut skipped = 0;
    let mut written = 0;
    let mut peak = 0.0_f32;
    let consume = |chunk: &[f32]| {
        let chunk_frames = (chunk.len() / 2) as u64;
        let skip = skip_frames.saturating_sub(skipped).min(chunk_frames);
        skipped += skip;
        let take = (chunk_frames - skip).min(output_frames - written);
        let samples = &chunk[(skip * 2) as usize..((skip + take) * 2) as usize];
        if !samples.is_empty() {
            peak = samples.iter().fold(peak, |current, sample| current.max(sample.abs()));
            written += take;
        }
        write(samples)
    };
    let render = if unclamped {
        daw_engine::render_offline_unclamped(compiled.graph, render_frames, &metronome_off, consume)
    } else {
        daw_engine::render_offline_checked(compiled.graph, render_frames, &metronome_off, consume)
    };
    let workers = finish_offline_plugins(compiled.runtimes);
    render.map_err(|error| error.to_string())?;
    workers?;
    if written != output_frames {
        return Err(format!("export wrote {written} frames instead of {output_frames}"));
    }
    Ok(peak)
}

impl Studio {
    fn compiled_plugin_export_graph(&mut self) -> Result<PluginExportGraph, String> {
        self.compiled_plugin_export_channel(None)
    }

    fn compiled_plugin_export_channel(&mut self, channel: Option<u64>) -> Result<PluginExportGraph, String> {
        if let Some(instrument) = self.project.tracks.iter()
            .filter(|track| track.kind == TrackKind::Midi && track.frozen.is_none()
                && !track.live_clap().is_some_and(|insert| insert.enabled))
            .filter_map(|track| track.instrument.as_ref())
            .find(|instrument| instrument.native_device().is_none()
                && !self.soundfonts.contains_key(&instrument.bank))
        {
            return Err(format!("arrangement export needs the assigned soundfont bank: {}", instrument.bank));
        }
        // Keep playback's workers and state handles intact. The export graph
        // gets a completely separate set of fresh child processes.
        let playback_runtimes = std::mem::take(&mut self.live_plugin_runtimes);
        let playback_controls = std::mem::take(&mut self.live_clap_controls);
        let playback_rack_controls = std::mem::take(&mut self.live_rack_plugin_controls);
        let playback_errors = std::mem::take(&mut self.live_plugin_errors);
        let compiled = self.compiled_export_routing(PluginGraphMode::Offline, false, channel);
        let runtimes = std::mem::take(&mut self.live_plugin_runtimes);
        let _ = std::mem::take(&mut self.live_clap_controls);
        self.live_plugin_runtimes = playback_runtimes;
        self.live_clap_controls = playback_controls;
        self.live_rack_plugin_controls = playback_rack_controls;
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
        let latency_frames = graph.node_output_latency(MASTER_ID)
            .unwrap_or_default().max(latency_frames);
        let tail_frames = tail_frames.saturating_add(graph.native_spatial_tail_frames());
        Ok(PluginExportGraph {
            graph,
            runtimes,
            latency_frames,
            tail_frames,
        })
    }

}

#[cfg(test)]
mod export_tests {
    use super::*;

    fn write_test_wav(path: &Path, channels: u16, frame: &[f32]) {
        let mut wav = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for _ in 0..512 {
            for &sample in frame {
                wav.write_sample(sample).unwrap();
            }
        }
        wav.finalize().unwrap();
    }

    #[test]
    fn top_level_group_direct_and_return_stems_sum_to_the_mix() {
        let directory = std::env::temp_dir().join(format!("rusty-stems-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("fixture.wav");
        write_test_wav(&source, 2, &[0.25, -0.125]);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Stems", Tempo::default());
        let mut child = Track::new(1, "Grouped source", TrackKind::Audio);
        child.group_id = Some(3);
        child.volume = 0.7;
        child.pan = -0.3;
        child.clips.push(printed_clip(5, source.clone(), 32, PPQ));
        let mut direct = Track::new(2, "Direct source", TrackKind::Audio);
        direct.clips.push(printed_clip(6, source, 0, PPQ));
        direct.sends.push(daw_core::model::TrackSend {
            return_id: 4, level: 0.5, pre_fader: true,
        });
        let mut group = Track::new(3, "Group", TrackKind::Group);
        group.volume = 0.8;
        let mut return_track = Track::new(4, "Return", TrackKind::Return);
        return_track.pan = 0.4;
        studio.project.tracks = vec![child, direct, group, return_track];
        let schedule = studio.compiled_arrangement_schedule();
        let mut print = |channel| {
            let graph = studio.compiled_plugin_export_channel(channel).unwrap();
            let mut samples = Vec::new();
            stream_export(graph, &schedule, 37, 1400, channel.is_some(), |pcm| {
                samples.extend_from_slice(pcm);
                Ok(())
            }).unwrap();
            assert_eq!(samples.len(), 2800);
            assert!(samples.iter().any(|sample| sample.abs() > 0.02));
            samples
        };
        let mix = print(None);
        let mut sum = vec![0.0; mix.len()];
        for channel in [2, 3, 4] {
            for (sum, sample) in sum.iter_mut().zip(print(Some(channel))) {
                *sum += sample;
            }
        }
        let max_error = sum.iter().zip(mix).map(|(a, b)| (a - b).abs()).fold(0.0_f32, f32::max);
        assert!(max_error <= 10.0_f32.powf(-90.0 / 20.0), "{max_error}");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reopened_take_keeps_routing_and_gain_independent_through_track_and_master() {
        let dir = std::env::temp_dir().join(format!("rusty-take-routing-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stereo_take = dir.join("Stereo take.wav");
        let mono_take = dir.join("Mono take.wav");
        let stereo_import = dir.join("Stereo import.wav");
        let saved = dir.join("Routing.rusty");
        let export = dir.join("Mix.wav");

        let sample = 0.03125;
        write_test_wav(&stereo_take, 2, &[sample, -0.001]);
        write_test_wav(&mono_take, 1, &[sample]);
        write_test_wav(&stereo_import, 2, &[0.25, -0.5]);

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Track routing", Tempo::default());
        studio.selected_track = None;
        studio.import_audio(stereo_import.clone());
        let imported_id = studio.selected_track.unwrap();
        studio.project.track_mut(imported_id).unwrap().record_input_channels =
            daw_core::RecordInputChannels::Mono2;

        let take_id = studio.next_id;
        let take_clip_id = take_id + 1;
        let group_id = take_id + 2;
        let mut take = Track::new(take_id, "Record", TrackKind::Audio);
        take.solo = true;
        take.group_id = Some(group_id);
        take.clips.push(Clip {
            id: take_clip_id,
            start: MusicalTime::from_ticks(PPQ),
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(AudioClip {
                source: stereo_take,
                warped: false,
                warp: None,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0, reversed: false, pitch_semitones: 0.0, fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(take);
        studio.project.tracks.push(Track::new(group_id, "Vocals bus", TrackKind::Group));

        let content = serde_json::to_vec(&studio.project).unwrap();
        atomic_save_project(&saved, &content).unwrap();
        studio.load_project_path(saved.clone());
        assert!(studio.error.is_none(), "{:?}", studio.error);

        let start = studio.tick_to_frame(PPQ);
        let mut stereo = studio.compiled_graph().unwrap();
        assert_eq!(stereo.render_frame(0), StereoFrame::ZERO);
        assert_eq!(stereo.render_frame(start - 1), StereoFrame::ZERO);
        let original = stereo.render_frame(start);
        assert_eq!((original.left, original.right), (sample, -0.001));

        let take = studio.project.track_mut(take_id).unwrap();
        take.record_input_channels = daw_core::RecordInputChannels::Mono1;
        let ClipKind::Audio(audio) = &mut take.clips[0].kind else {
            panic!("recorded clip is audio");
        };
        audio.source = mono_take.clone();
        atomic_save_project(&saved, &serde_json::to_vec(&studio.project).unwrap()).unwrap();
        studio.load_project_path(saved);
        assert!(studio.error.is_none(), "{:?}", studio.error);

        let mut mono = studio.compiled_graph().unwrap();
        let centered = mono.render_frame(start);
        assert_eq!(
            (centered.left, centered.right),
            (original.left, original.left)
        );

        studio.project.track_mut(take_id).unwrap().pan = 1.0;
        let mut panned_graph = studio.compiled_graph().unwrap();
        let panned = panned_graph.render_frame(start);
        assert_eq!((panned.left, panned.right), (0.0, sample));
        panned_graph.set_pan(Studio::track_audio_node(take_id).unwrap(), -1.0);
        let panned = panned_graph.render_frame(start + 1);
        assert_eq!((panned.left, panned.right), (sample, 0.0));
        studio.project.track_mut(take_id).unwrap().pan = 0.0;

        studio.project.track_mut(group_id).unwrap().volume = 0.5;
        let mut group_mix = studio.compiled_graph().unwrap();
        let grouped = group_mix.render_frame(start);
        assert_eq!((grouped.left, grouped.right), (sample * 0.5, sample * 0.5));
        studio.project.track_mut(group_id).unwrap().volume = 1.0;

        // Change level only after confirming channel routing at unity.
        let gain = 2.0;
        let take = studio.project.track_mut(take_id).unwrap();
        let ClipKind::Audio(audio) = &mut take.clips[0].kind else {
            panic!("recorded clip is audio");
        };
        audio.gain = gain;
        let mut louder = studio.compiled_graph().unwrap();
        let boosted = louder.render_frame(start);
        assert_eq!((boosted.left, boosted.right), (sample * gain, sample * gain));

        let peak = render_mix_to_wav(
            studio.compiled_graph_with_live(false).unwrap(),
            &ArrangementSchedule::default(),
            start + 512,
            &export,
            48_000,
        )
        .unwrap();
        assert_eq!(peak, sample * gain);
        let mut rendered = hound::WavReader::open(&export).unwrap();
        let mut samples = rendered.samples::<f32>().skip((start * 2) as usize);
        assert_eq!(samples.next().unwrap().unwrap(), boosted.left);
        assert_eq!(samples.next().unwrap().unwrap(), boosted.right);
        let mut raw_take = hound::WavReader::open(mono_take).unwrap();
        assert_eq!(raw_take.samples::<f32>().next().unwrap().unwrap(), sample);

        studio.project.track_mut(take_id).unwrap().solo = false;
        studio.project.track_mut(imported_id).unwrap().solo = true;
        let mut imported = studio.compiled_graph().unwrap();
        let original_stereo = imported.render_frame(0);
        assert_eq!((original_stereo.left, original_stereo.right), (0.25, -0.5));
        assert_eq!(imported.render_frame(start), StereoFrame::ZERO);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn offline_mix_wav_contains_real_midi_notes_and_silence_outside_notes() {
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::midi(500_001)).add_node(NodeSpec::master(MASTER_ID));
        builder.route(500_001, MASTER_ID, 1.0);
        let graph = builder.build().unwrap();
        let events = [(480_u64, EngineCommand::NoteOn { node: 500_001, note: 69, velocity: 100 }),
            (2500, EngineCommand::NoteOff { node: 500_001, note: 69 })];
        let file = std::env::temp_dir().join(format!("rustie-export-test-{}.wav",std::process::id()));
        let schedule = ArrangementSchedule::new(events.to_vec(), Vec::new());
        let peak = render_mix_to_wav(graph, &schedule, 3000, &file, 48_000).unwrap();
        assert!(peak > 0.01);
        let mut wav = hound::WavReader::open(&file).unwrap();
        let samples = wav.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(samples.len(), 6000);
        assert!(samples[..960].iter().all(|v| *v == 0.0));
        assert!(samples[960..5000].iter().any(|v| v.abs() > 0.01));
        assert!(samples[5000..].iter().all(|v| *v == 0.0));
        let _ = fs::remove_file(file);
    }

    /// One sustained MIDI note per beat for two bars, with a volume lane
    /// that fades to silence over the first bar and a pan lane that sweeps
    /// hard left to hard right.
    fn automated_studio() -> (Studio, u64) {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project.tracks.retain(|track| track.kind != TrackKind::Midi);
        studio.project.metronome_enabled = true; // export must still be silent of it
        let mut track = Track::new(91, "PAD", TrackKind::Midi);
        track.clips.push(Clip {
            id: 92,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Midi(MidiClip {
                notes: (0..8).map(|beat| MidiNote { expression: None,
                    step: Default::default(),
                    pitch: 57,
                    start: MusicalTime::from_ticks(beat * PPQ),
                    duration: MusicalTime::from_ticks(PPQ - PPQ / 8),
                    velocity: 110,
                    muted: false,
                }).collect(),
                ..Default::default()
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        let mut volume = AutomationLane::new(AutomationTarget::Volume);
        volume.set_point(MusicalTime::ZERO, 1.0);
        volume.set_point(MusicalTime::from_ticks(4 * PPQ), 0.0);
        let mut pan = AutomationLane::new(AutomationTarget::Pan);
        pan.set_point(MusicalTime::ZERO, -1.0);
        pan.set_point(MusicalTime::from_ticks(4 * PPQ), 1.0);
        track.automation.push(volume);
        track.automation.push(pan);
        studio.project.tracks.push(track);
        let end = studio.tick_to_frame(8 * PPQ);
        (studio, end)
    }

    #[test]
    fn export_matches_playback_with_delay_filter_lfo_and_limiter() {
        let (mut studio, frames) = automated_studio();
        let track = studio.project.track_mut(91).unwrap();
        track.automation.clear();
        let mut filter = BuiltinEffect::new(BuiltinEffectKind::Filter);
        filter.beat.cutoff_hz = 1_200.0;
        filter.beat.resonance = 0.6;
        filter.beat.lfo_depth = 0.6;
        filter.beat.lfo_sync = daw_core::LfoSync::L8;
        let mut delay = BuiltinEffect::new(BuiltinEffectKind::Delay);
        delay.beat.ping_pong = true;
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        limiter.beat.limiter_gain_db = 12.0;
        track.effects = vec![filter, delay, BuiltinEffect::new(BuiltinEffectKind::Saturator), limiter];
        let file = std::env::temp_dir()
            .join(format!("rustie-export-beatfx-{}.wav", std::process::id()));
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        let _ = fs::remove_file(&file);

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 441 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());
        assert!(exported.iter().any(|s| s.abs() > 0.05), "audible");
        let first = exported.iter().zip(&played).position(|(a, b)| a != b);
        assert_eq!(first, None, "export and playback differ");
        // The limiter (+12 dB in) holds its -0.3 dB ceiling in the export.
        let ceiling = 10_f32.powf(-0.3 / 20.0);
        assert!(exported.iter().all(|s| s.abs() <= ceiling + 1e-6));
    }

    #[test]
    fn utility_gain_phase_width_and_dc_match_export_and_playback() {
        let (mut studio, frames) = automated_studio();
        let track = studio.project.track_mut(91).unwrap();
        track.automation.clear();
        let mut utility = BuiltinEffect::new(BuiltinEffectKind::Utility);
        utility.utility.gain_db = -6.0;
        utility.utility.width = 0.4;
        utility.utility.phase = daw_core::UtilityPhase::InvertLeft;
        utility.utility.bass_mono_hz = 120.0;
        utility.utility.dc_filter = true;
        track.effects = vec![utility];
        let file = std::env::temp_dir()
            .join(format!("rustie-export-utility-{}.wav", std::process::id()));
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        let _ = fs::remove_file(&file);

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 441 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());
        assert!(exported.iter().any(|sample| sample.abs() > 0.02), "audible");
        assert_eq!(
            exported.iter().zip(&played).position(|(a, b)| a != b),
            None,
            "UTILITY export and playback differ"
        );
    }

    #[test]
    fn dynamics_latency_aligned_on_bypass_and_export() {
        for rate in [44_100, 48_000, 88_200, 96_000] {
            check_dynamics_alignment(rate, false);
            check_dynamics_alignment(rate, true);
        }
    }

    fn check_dynamics_alignment(rate: u32, master_fx: bool) {
        let (mut studio, _) = automated_studio();
        studio.sample_rate = rate;
        studio.project.metronome_enabled = false;
        studio.project.track_mut(91).unwrap().automation.clear();
        let master_delay = if master_fx {
            studio.project.master.effects = vec![
                BuiltinEffect::new(BuiltinEffectKind::Saturator),
                BuiltinEffect::new(BuiltinEffectKind::Limiter),
            ];
            use daw_engine::beat_effects::{SATURATOR_LATENCY, limiter_lookahead};
            (SATURATOR_LATENCY + limiter_lookahead(rate)) as u64
        } else {
            0
        };
        let mut reference = None;
        for (enabled, ahead, wet) in [
            (false, 5., 1.),
            (true, 0., 0.),
            (true, 5., 0.),
            (true, 5., 1.),
        ] {
            let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
            gate.dynamics.gate_lookahead = ahead;
            gate.enabled = enabled;
            gate.wet = wet;
            let mut transient = BuiltinEffect::new(BuiltinEffectKind::Transient);
            transient.dynamics.transient_attack = 0.8;
            studio.project.track_mut(91).unwrap().effects = vec![gate, transient];
            let schedule = studio.compiled_arrangement_schedule();
            let mut graph = studio.compiled_graph_with_live(false).unwrap();
            let latency = master_delay + if enabled {
                (rate as f32 * ahead / 1000.).round() as u64
            } else {
                0
            };
            assert_eq!(graph.node_output_latency(MASTER_ID), Some(latency));
            let offline = studio.compiled_plugin_export_graph().unwrap();
            assert_eq!(offline.latency_frames, latency);
            let mut exported = Vec::new();
            stream_export(offline, &schedule, 0, 8192, false, |samples| {
                exported.extend_from_slice(samples);
                Ok(())
            })
            .unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let skip = latency as usize * 2;
            let mut played = Vec::new();
            let mut buffer = [0.; 314];
            while played.len() < exported.len() + skip {
                engine.process_interleaved(&mut buffer, 2);
                played.extend_from_slice(&buffer);
            }
            assert!(exported.iter().any(|v: &f32| v.abs() > 0.001));
            assert_eq!(
                exported
                    .iter()
                    .zip(&played[skip..])
                    .position(|(a, b)| a != b),
                None,
                "rate {rate} lookahead {ahead}"
            );
            if !enabled {
                reference = Some(exported);
            } else if wet == 0. {
                assert_eq!(
                    exported
                        .iter()
                        .zip(reference.as_ref().unwrap())
                        .position(|(a, b)| a != b),
                    None
                );
            }
        }
    }

    #[test]
    fn spatial_return_tail_matches_playback_and_export_samples() {
        let (mut studio, _) = automated_studio();
        studio.project.metronome_enabled = false;
        let convolution = BuiltinEffect::new(BuiltinEffectKind::Convolution);
        let mut hall = BuiltinEffect::new(BuiltinEffectKind::PlateHall);
        hall.spatial.voice = FdnVoice::Hall;
        hall.wet = 0.6;
        hall.decay_s = 2.4;
        let track = studio.project.track_mut(91).unwrap();
        track.automation.clear();
        let ClipKind::Midi(notes) = &mut track.clips[0].kind else { unreachable!() };
        notes.notes.truncate(1);
        track.clips[0].duration = MusicalTime::from_ticks(PPQ);
        // Keep the dry signal too, with no delay compensation for convolution.
        track.sends = vec![daw_core::TrackSend::post_fader(92, 0.65)];
        let mut returns = Track::new(92, "space", TrackKind::Return);
        returns.effects = vec![convolution, hall];
        studio.project.tracks.push(returns);
        studio.project.master.effects.push(BuiltinEffect::new(BuiltinEffectKind::Spectrum));
        studio.project.master.effects.push(BuiltinEffect::new(BuiltinEffectKind::Tuner));
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        assert_eq!(graph.node_output_latency(MASTER_ID), Some(0));
        assert!(graph.native_spatial_tail_frames() >= 16 * 48_000);
        assert_eq!(graph.take_analysis_readers().len(), 2);
        let schedule = studio.compiled_arrangement_schedule();
        let exported_graph = studio.compiled_plugin_export_graph().unwrap();
        assert_eq!(exported_graph.latency_frames, 0);
        assert_eq!(exported_graph.tail_frames, graph.native_spatial_tail_frames());
        // The performance ends before this 3 s render. Compare actual
        // samples across both render chunk sizes, including the wet tail.
        let frames = 3 * 48_000;
        let mut exported = Vec::new();
        stream_export(exported_graph, &schedule, 0, frames, false, |samples| {
            exported.extend_from_slice(samples);
            Ok(())
        }).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 157 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());
        assert_eq!(exported.len(), frames as usize * 2);
        assert!(exported[2 * 96_000..].iter().any(|sample| sample.abs() > 0.00001));
        assert_eq!(exported.iter().zip(&played).position(|(a, b)| a != b), None);
    }

    #[test]
    fn ramp_and_seven_eight_match_analytic_note_frames_in_playback_and_export() {
        let (mut studio, _) = automated_studio();
        studio.project.metronome_enabled = false;
        let seven_eight = TimeSignature::new(7, 8).unwrap();
        studio.apply_tempo_lane_edit(TempoLaneEdit::Meter(1, seven_eight));
        let start = 4 * PPQ;
        let end = start + 7 * PPQ / 2;
        let at = MusicalTime::from_ticks;
        for (tick, bpm) in [(0, 100.0), (start, 100.0), (end, 140.0)] {
            studio.apply_tempo_lane_edit(TempoLaneEdit::Point { original: None, at: at(tick), bpm });
        }
        studio.apply_tempo_lane_edit(TempoLaneEdit::Ramp(at(start), true));
        assert_eq!(snap_timeline_tick(studio.project.time_signature, &studio.project.meter_changes, ArrangeGrid::Bar, true, end + 1), end);
        assert_eq!(daw_core::meter::bar_start_tick(&studio.project.meter_changes,
            studio.project.time_signature, 2), end);
        let track = studio.project.track_mut(91).unwrap();
        track.automation.clear();
        let ClipKind::Midi(clip) = &mut track.clips[0].kind else { unreachable!() };
        let ticks = [start, start + PPQ, end];
        clip.notes.truncate(ticks.len());
        for (note, tick) in clip.notes.iter_mut().zip(ticks) {
            note.start = at(tick);
            note.duration = at(PPQ / 4);
        }
        let expected = ticks.map(|tick| {
            let ramp_quarters = 3.5_f64;
            let bpm = 100.0 + 40.0 * (tick - start) as f64 / (end - start) as f64;
            ((2.4 + 60.0 * ramp_quarters / 40.0 * (bpm / 100.0).ln()) * 48_000.0).round() as u64
        });
        let notes: Vec<_> = studio.compiled_midi_events().into_iter().filter_map(|(frame, command)| {
            matches!(command, EngineCommand::NoteOn { .. }).then_some(frame)
        }).collect();
        assert_eq!(notes, expected);
        let frames = studio.tick_to_frame(8 * PPQ);
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let file = std::env::temp_dir().join(format!("rusty-ramp-meter-{}.wav", std::process::id()));
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        let _ = fs::remove_file(&file);
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut buffer = [0.0; 442 * 2];
        for samples in exported.chunks(buffer.len()) {
            engine.process_interleaved(&mut buffer, 2);
            assert_eq!(samples, &buffer[..samples.len()]);
        }
        for frame in expected {
            let index = frame as usize * 2;
            assert!(exported[index - 32..index].iter().all(|&sample| sample == 0.0));
            assert!(exported[index..index + 512].iter().any(|sample| sample.abs() > 0.001));
        }
    }

    #[test]
    fn export_is_sample_identical_to_playback_and_carries_automation() {
        let (mut studio, frames) = automated_studio();
        let file = std::env::temp_dir()
            .join(format!("rustie-export-parity-{}.wav", std::process::id()));
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        let _ = fs::remove_file(&file);

        // Playback: the same graph and sequencer driven by device-sized callbacks.
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 441 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());
        assert_eq!(exported.len() as u64, frames * 2);
        let first = exported.iter().zip(&played).position(|(a, b)| a != b);
        assert_eq!(first, None, "export and playback differ");

        // Automation is in the export: the pan sweep starts hard left, and
        // the fade leaves the second bar silent although notes still play.
        let beat = (frames / 8) as usize;
        let energy = |range: std::ops::Range<usize>, channel: usize| -> f32 {
            exported[range.start * 2..range.end * 2].iter().skip(channel).step_by(2)
                .map(|s| s * s).sum()
        };
        assert!(energy(0..beat / 2, 0) > 0.0);
        assert!(energy(0..beat / 2, 1) < energy(0..beat / 2, 0) * 0.05, "starts left");
        assert!(energy(5 * beat..8 * beat, 0) + energy(5 * beat..8 * beat, 1) < 1e-6,
            "faded out");
    }

    #[test]
    fn seeded_midi_fx_export_matches_playback_with_authored_automation() {
        let (mut studio, frames) = automated_studio();
        studio.project.name = "Seeded MIDI FX parity".into();
        let track = studio.project.track_mut(91).unwrap();
        track.automation.clear();
        let mut random = daw_core::MidiEffect::new(daw_core::MidiEffectKind::Random);
        random.uid = 123;
        random.params[0] = 0.0; // The automation lane opens Chance.
        random.params[1] = 12.0;
        let mut note_length = daw_core::MidiEffect::new(daw_core::MidiEffectKind::NoteLength);
        note_length.params[0] = 75.0; // 3,600 frames, spanning many playback callbacks.
        let mut chance = AutomationLane::new(AutomationTarget::DeviceParam {
            device_uid: random.uid,
            param: 0,
        });
        chance.set_point(MusicalTime::ZERO, 1.0);
        track.automation.push(chance);
        // Keep Chance open but actually move RANDOM's interval through several
        // authored points, rather than qualifying a single static assignment.
        let mut interval = AutomationLane::new(AutomationTarget::DeviceParam {
            device_uid: random.uid,
            param: 2,
        });
        interval.set_point(MusicalTime::ZERO, 0.5);
        interval.set_point(MusicalTime::from_ticks(PPQ / 32), 0.75);
        interval.set_point(MusicalTime::from_ticks(PPQ / 16), 0.25);
        interval.set_point(MusicalTime::from_ticks(PPQ), 0.5);
        track.automation.push(interval);
        track.midi_effects = vec![random, note_length];

        let compiled = studio.compiled_plugin_export_graph().unwrap();
        let export_schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
        let file = std::env::temp_dir()
            .join(format!("rusty-export-midi-fx-{}.wav", std::process::id()));
        let peak = render_mix_to_wav_compensated(
            compiled.graph,
            &export_schedule,
            frames,
            compiled.latency_frames,
            &file,
            48_000,
            compiled.runtimes,
        )
        .unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        fs::remove_file(&file).unwrap();
        assert_eq!(exported.len() as u64, frames * 2);
        assert!(peak > 0.01, "the Chance lane lets notes through");
        let beat_samples = (studio.tick_to_frame(PPQ) * 2) as usize;
        let note_samples = 3_600 * 2;
        assert!(
            exported.chunks_exact(beat_samples).all(|beat| {
                beat[..note_samples].iter().any(|sample| sample.abs() > 0.01)
                    && beat[note_samples..].iter().all(|sample| *sample == 0.0)
            }),
            "each note ends at the NOTE LEN frame"
        );
        assert!(
            exported.chunks_exact(beat_samples).skip(1)
                .any(|beat| beat[..note_samples] != exported[..note_samples]),
            "RANDOM changes the pitch of repeated identical input notes"
        );

        for callback_frames in [63, 441, 1024] {
            let mut graph = studio.compiled_graph().unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&studio.compiled_arrangement_schedule()));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut buffer = vec![0.0; callback_frames * 2];
            for (block, expected) in exported.chunks(buffer.len()).enumerate() {
                let played = &mut buffer[..expected.len()];
                engine.process_interleaved(played, 2);
                let first = played.iter().zip(expected).position(|(a, b)| a.to_bits() != b.to_bits());
                assert_eq!(first, None, "{callback_frames}-frame callback {block}");
            }
        }
    }

    #[test]
    fn master_fader_automation_matches_export_and_chases_at_seek_and_loop() {
        let (mut studio, frames) = automated_studio();
        studio.project.track_mut(91).unwrap().automation.clear();
        let mut lane = AutomationLane::new(AutomationTarget::MasterVolume);
        lane.set_point(MusicalTime::ZERO, 1.0);
        lane.set_point(MusicalTime::from_ticks(4 * PPQ), 0.0);
        studio.project.master.automation.push(lane);
        let schedule = studio.compiled_arrangement_schedule();
        let file = std::env::temp_dir()
            .join(format!("rusty-export-master-parity-{}.wav", std::process::id()));
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        fs::remove_file(&file).unwrap();
        let silent = studio.tick_to_frame(5 * PPQ) as usize;
        assert!(exported[..silent * 2].iter().any(|sample| sample.abs() > 0.02));
        assert!(exported[silent * 2..].iter().all(|sample| *sample == 0.0));

        for block_frames in [1, 64, 128, 512] {
            let mut graph = studio.compiled_graph_with_live(false).unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = vec![0.0; block_frames * 2];
            for expected in exported.chunks(block.len()) {
                engine.process_interleaved(&mut block[..expected.len()], 2);
                assert_eq!(&block[..expected.len()], expected, "{block_frames}-frame callback");
            }

            let end = studio.tick_to_frame(6 * PPQ);
            controller.immediate(EngineCommand::SetArrangementLoop {
                start: 0, end, enabled: true,
            }).unwrap();
            controller.seek_arrangement(silent as u64, 2).unwrap();
            let mut to_wrap = vec![0.0; (end as usize - silent) * 2];
            for chunk in to_wrap.chunks_mut(block.len()) {
                engine.process_interleaved(chunk, 2);
            }
            assert!(to_wrap.iter().all(|sample| *sample == 0.0), "seek chases gain to zero");
            let mut after_wrap = vec![0.0; 2048];
            for chunk in after_wrap.chunks_mut(block.len()) {
                engine.process_interleaved(chunk, 2);
            }
            assert!(after_wrap.iter().any(|sample| sample.abs() > 0.02), "loop chases gain back to unity");
        }

        studio.schedule = schedule;
        studio.playing = true;
        studio.playback_view = View::Arrangement;
        assert!(studio.mixer_route_commands().is_empty(), "mixer updates leave the lane in control");
        studio.playback_view = View::Session;
        assert!(matches!(studio.mixer_route_commands().as_slice(),
            [EngineCommand::RampGain { node: MASTER_ID, .. }]));
    }

    #[test]
    fn authored_pre_fader_send_automation_matches_export_and_respects_mute() {
        let (mut studio, frames) = automated_studio();
        let source = studio.project.track_mut(91).unwrap();
        source.volume = 0.0;
        source.automation.clear();
        source.sends.push(daw_core::TrackSend { return_id: 93, level: 0.5, pre_fader: true });
        studio.project.tracks.push(Track::new(93, "A Return", TrackKind::Return));
        let target = AutomationTarget::Send { return_id: 93 };
        studio.add_automation_lane(91, target);
        let lane = &mut studio.project.track_mut(91).unwrap().automation[0];
        assert_eq!(lane.points[0].value, 0.5);
        lane.set_point(MusicalTime::from_ticks(4 * PPQ), 0.0);
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
        assert_eq!(schedule.curves().len(), 1);
        let file = std::env::temp_dir()
            .join(format!("rusty-export-send-parity-{}.wav", std::process::id()));
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        fs::remove_file(&file).unwrap();
        let silent = studio.tick_to_frame(5 * PPQ) as usize;
        assert!(exported[..silent * 2].iter().any(|sample| sample.abs() > 0.01));
        assert!(exported[silent * 2..].iter().all(|sample| *sample == 0.0));

        let mut graph = studio.compiled_graph_with_live(true).unwrap();
        let live_schedule = studio.compiled_arrangement_schedule();
        assert_eq!(live_schedule, schedule);
        graph.set_sequencer(ArrangementSequencer::new(&live_schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut block = [0.0; 128 * 2];
        for expected in exported.chunks(block.len()) {
            engine.process_interleaved(&mut block[..expected.len()], 2);
            assert_eq!(&block[..expected.len()], expected);
        }

        let loop_end = studio.tick_to_frame(6 * PPQ);
        controller.immediate(EngineCommand::SetArrangementLoop {
            start: 0, end: loop_end, enabled: true,
        }).unwrap();
        controller.seek_arrangement(loop_end - 128, 2).unwrap();
        engine.process_interleaved(&mut block, 2);
        assert!(block.iter().all(|sample| *sample == 0.0), "seek chases the zero send");
        engine.process_interleaved(&mut block, 2);
        assert_eq!(&block, &exported[..256], "loop restarts the send ramp");

        studio.schedule = live_schedule;
        studio.playing = true;
        studio.playback_view = View::Arrangement;
        studio.project.track_mut(91).unwrap().muted = true;
        for command in studio.mixer_route_commands() {
            controller.immediate(command).unwrap();
        }
        controller.seek_arrangement(0, 3).unwrap();
        engine.process_interleaved(&mut block, 2);
        assert!(block.iter().all(|sample| *sample == 0.0));
        studio.project.track_mut(91).unwrap().muted = false;
        for command in studio.mixer_route_commands() {
            controller.immediate(command).unwrap();
        }
        engine.process_interleaved(&mut block, 2);
        assert!(block.iter().any(|sample| sample.abs() > 0.01));
    }

    #[test]
    fn native_instrument_lane_matches_export_and_chases() {
        let (mut studio, _) = automated_studio();
        let instrument = daw_core::BuiltinInstrument::new(daw_core::LNF1_BANK, "default");
        let uid = instrument.uid;
        let param = daw_engine::Lnf1ParamId::OutputLevel as u16;
        let track = studio.project.track_mut(91).unwrap();
        track.automation.clear();
        track.instrument = Some(instrument);
        studio.show_native_instrument_lane(&egui::Context::default(), 91, uid, param);
        let lane = &mut studio.project.track_mut(91).unwrap().automation[0];
        lane.set_point(MusicalTime::ZERO, 1.0);
        lane.set_point(MusicalTime::from_ticks(PPQ / 4), 0.2);
        lane.set_point(MusicalTime::from_ticks(PPQ / 2), 0.8);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.0);
        let schedule = studio.compiled_arrangement_schedule();
        assert_eq!(schedule.curves().len(), 1);
        let frames = studio.tick_to_frame(2 * PPQ);
        let file = std::env::temp_dir()
            .join(format!("rusty-export-native-instrument-{}.wav", std::process::id()));
        render_mix_to_wav(studio.compiled_graph_with_live(false).unwrap(), &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        fs::remove_file(&file).unwrap();
        assert!(exported.iter().any(|sample| sample.abs() > 0.001));
        for block_frames in [1, 64, 128, 512] {
            let mut graph = studio.compiled_graph_with_live(true).unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = vec![0.0; block_frames * 2];
            for expected in exported.chunks(block.len()) {
                engine.process_interleaved(&mut block[..expected.len()], 2);
                assert_eq!(&block[..expected.len()], expected, "{block_frames}-frame callback");
            }
        }
        // A lane points at the stable instrument instance, not a kind or index.
        studio.project.track_mut(91).unwrap().instrument =
            Some(daw_core::BuiltinInstrument::new(daw_core::LNF1_BANK, "default"));
        assert!(studio.compiled_arrangement_schedule().curves().is_empty());
    }

    #[test]
    fn filter_cutoff_automation_matches_export_and_chases_at_seek_and_loop() {
        let (mut studio, frames) = automated_studio();
        let track = studio.project.track_mut(91).unwrap();
        track.automation.clear();
        let filter = BuiltinEffect::new(BuiltinEffectKind::Filter);
        let uid = filter.uid;
        track.effects.push(filter);
        studio.show_native_effect_lane(&egui::Context::default(), 91, uid, daw_core::EffectParam::Cutoff);
        let lane = &mut studio.project.track_mut(91).unwrap().automation[0];
        lane.set_point(MusicalTime::ZERO, 1.0);
        lane.set_point(MusicalTime::from_ticks(2 * PPQ), 1.0);
        lane.set_point(MusicalTime::from_ticks(4 * PPQ), 0.0);

        let schedule = studio.compiled_arrangement_schedule();
        assert_eq!(schedule.curves().len(), 1);
        studio.project.track_mut(91).unwrap().automation[0].enabled = false;
        let manual_schedule = studio.compiled_arrangement_schedule();
        studio.project.track_mut(91).unwrap().automation[0].enabled = true;
        let file = std::env::temp_dir()
            .join(format!("rusty-export-filter-automation-{}.wav", std::process::id()));
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        fs::remove_file(&file).unwrap();
        let peak = |pcm: &[f32]| pcm.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        let beat = studio.tick_to_frame(PPQ) as usize;
        let loud = peak(&exported[beat / 4 * 2..beat / 2 * 2]);
        let quiet = peak(&exported[beat * 5 * 2..beat * 6 * 2]);
        assert!(loud > 0.05 && quiet < loud * 0.05, "loud {loud}, quiet {quiet}");

        for block_frames in [1, 64, 128, 512] {
            let mut graph = studio.compiled_graph_with_live(true).unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = vec![0.0; block_frames * 2];
            for expected in exported.chunks(block.len()) {
                engine.process_interleaved(&mut block[..expected.len()], 2);
                assert_eq!(&block[..expected.len()], expected, "{block_frames}-frame callback");
            }

            controller.immediate(EngineCommand::SetArrangementLoop {
                start: 0, end: (beat * 6) as u64, enabled: true,
            }).unwrap();
            let mut segment = vec![0.0; beat * 2];
            let mut render_beat = |segment: &mut [f32]| {
                for chunk in segment.chunks_mut(block.len()) {
                    engine.process_interleaved(chunk, 2);
                }
            };
            controller.seek_arrangement((beat * 5) as u64, 2).unwrap();
            render_beat(&mut segment);
            render_beat(&mut segment);
            assert!(peak(&segment[beat / 4 * 2..beat / 2 * 2]) > loud * 0.8, "loop chase");
            controller.seek_arrangement((beat * 5) as u64, 3).unwrap();
            render_beat(&mut segment);
            assert!(peak(&segment[beat / 4 * 2..beat / 2 * 2]) < loud * 0.05, "seek chase");

            if block_frames == 128 {
                studio.effect_params[&(91, uid)].set(daw_core::EffectParam::Cutoff.index(), 20_000.0);
                controller.seek_arrangement((beat * 5) as u64, 4).unwrap();
                render_beat(&mut segment);
                assert!(peak(&segment[beat / 4 * 2..beat / 2 * 2]) < loud * 0.05, "UI bank cannot overwrite active automation");
                controller.replace_sequencer(ArrangementSequencer::new(&manual_schedule).with_revision(1)).unwrap();
                render_beat(&mut segment);
                assert!(peak(&segment[beat / 4 * 2..beat / 2 * 2]) > loud * 0.8, "disabling lane restores manual cutoff");
            }
        }

        studio.project.track_mut(91).unwrap().effects[0].enabled = false;
        assert!(studio.compiled_arrangement_schedule().curves().is_empty());
        let track = studio.project.track_mut(91).unwrap();
        track.effects[0] = BuiltinEffect::new(BuiltinEffectKind::Filter);
        assert!(studio.compiled_arrangement_schedule().curves().is_empty(), "replacement gets its own ID");

        let master_filter = BuiltinEffect::new(BuiltinEffectKind::Filter);
        let master_uid = master_filter.uid;
        studio.project.master.effects.push(master_filter);
        studio.show_native_effect_lane(&egui::Context::default(), MASTER_CHANNEL_KEY, master_uid, daw_core::EffectParam::Cutoff);
        let lane = &mut studio.project.master.automation[0];
        lane.set_point(MusicalTime::ZERO, 0.0);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.0);
        lane.set_point(MusicalTime::from_ticks(2 * PPQ), 1.0);
        let master = studio.compiled_arrangement_schedule();
        assert!(matches!(master.curves(), [AutomationCurve {
            node: MASTER_ID, param: AutomationParam::NativeEffect { device, .. }, ..
        }] if *device == master_uid));
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &master, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        fs::remove_file(&file).unwrap();
        let mut graph = studio.compiled_graph_with_live(true).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&master));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut block = [0.0; 1024];
        for expected in exported.chunks(block.len()) {
            engine.process_interleaved(&mut block[..expected.len()], 2);
            assert_eq!(&block[..expected.len()], expected, "master cutoff parity");
        }
        assert!(peak(&exported[beat * 5 * 2..beat * 6 * 2]) > 0.05, "master cutoff opens");
    }

    #[test]
    fn filter_resonance_and_beat_fx_mix_match_export_and_restore_manual_values() {
        use daw_core::EffectParam;

        for (kind, param) in [
            (BuiltinEffectKind::Filter, EffectParam::Resonance),
            (BuiltinEffectKind::Bitcrusher, EffectParam::Wet),
            (BuiltinEffectKind::Chorus, EffectParam::Wet),
            (BuiltinEffectKind::Flanger, EffectParam::Wet),
            (BuiltinEffectKind::Phaser, EffectParam::Wet),
            (BuiltinEffectKind::AutoPan, EffectParam::LfoDepth),
        ] {
            let modulation = matches!(
                kind,
                BuiltinEffectKind::Chorus
                    | BuiltinEffectKind::Flanger
                    | BuiltinEffectKind::Phaser
                    | BuiltinEffectKind::AutoPan
            );
            let (mut studio, _) = automated_studio();
            let track = studio.project.track_mut(91).unwrap();
            track.automation.clear();
            let mut effect = BuiltinEffect::new(kind);
            effect.beat.cutoff_hz = 220.0;
            effect.beat.slope_24 = false;
            effect.beat.bits = 1.0;
            if kind == BuiltinEffectKind::Chorus {
                effect.beat.chorus.delay_ms = 25.0;
                effect.beat.chorus.depth = 0.0;
                effect.beat.chorus.feedback = 0.0;
            }
            // Time-invariant sweeps, so a seek lands on the exported sound.
            effect.beat.flanger.depth = 0.0;
            effect.beat.flanger.delay_ms = 3.0;
            effect.beat.phaser.depth = 0.0;
            effect.beat.phaser.centre_hz = 300.0;
            effect.beat.auto_pan.mode = daw_core::AutoPanMode::Tremolo;
            let uid = effect.uid;
            track.effects.push(effect);
            let manual_schedule = studio.compiled_arrangement_schedule();
            let mut lane = AutomationLane::new(AutomationTarget::DeviceParam {
                device_uid: uid, param: param as u16,
            });
            for (beat, value) in [(0, 0.0), (1, 0.0), (2, 1.0)] {
                lane.set_point(MusicalTime::from_ticks(beat * PPQ), value);
            }
            studio.project.track_mut(91).unwrap().automation.push(lane);
            let schedule = studio.compiled_arrangement_schedule();
            assert_eq!(schedule.curves().len(), 1);
            let file = std::env::temp_dir()
                .join(format!("rusty-export-native-{kind:?}-{}.wav", std::process::id()));
            let beat = studio.tick_to_frame(PPQ) as usize;
            let graph = studio.compiled_graph_with_live(false).unwrap();
            render_mix_to_wav(graph, &schedule, (beat * 3) as u64, &file, 48_000).unwrap();
            let exported: Vec<f32> = hound::WavReader::open(&file).unwrap()
                .into_samples::<f32>().map(Result::unwrap).collect();
            fs::remove_file(&file).unwrap();
            let peak = |pcm: &[f32]| pcm[beat / 2..beat]
                .iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            let first = peak(&exported[..beat * 2]);
            let last = peak(&exported[beat * 4..]);
            if modulation {
                let dry = &exported[..beat * 2];
                let wet = &exported[beat * 4..beat * 6];
                assert!(dry.iter().zip(wet).any(|(a, b)| (a - b).abs() > 0.02));
            } else {
                assert!((first - last).abs() > 0.03, "{kind:?}: {first} vs {last}");
            }

            for block_frames in [64, 512] {
                let mut graph = studio.compiled_graph_with_live(true).unwrap();
                graph.set_sequencer(ArrangementSequencer::new(&schedule));
                let (mut controller, mut engine) = daw_engine::create_engine(graph);
                controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
                controller.seek_arrangement(0, 1).unwrap();
                controller.immediate(EngineCommand::Play).unwrap();
                let mut block = vec![0.0; block_frames * 2];
                for expected in exported.chunks(block.len()) {
                    engine.process_interleaved(&mut block[..expected.len()], 2);
                    assert_eq!(&block[..expected.len()], expected, "{kind:?}, {block_frames} frames");
                }

                controller.immediate(EngineCommand::SetArrangementLoop {
                    start: 0, end: (beat * 3) as u64, enabled: true,
                }).unwrap();
                studio.effect_params[&(91, uid)].set(param.index(), 0.0);
                let mut pcm = vec![0.0; beat * 2];
                let mut read_peak = || {
                    for chunk in pcm.chunks_mut(block_frames * 2) {
                        engine.process_interleaved(chunk, 2);
                    }
                    peak(&pcm)
                };
                controller.seek_arrangement((beat * 2) as u64, 2).unwrap();
                assert!((read_peak() - last).abs() < 0.02, "{kind:?}: seek with live bank edit");
                assert!((read_peak() - first).abs() < 0.02, "{kind:?}: loop chase");
                controller.replace_sequencer(ArrangementSequencer::new(&manual_schedule).with_revision(1)).unwrap();
                controller.seek_arrangement((beat * 2) as u64, 3).unwrap();
                assert!((read_peak() - first).abs() < 0.02, "{kind:?}: manual fallback");
            }
        }
    }

    fn test_insert(name: &str) -> daw_core::ClapLiveInsert {
        daw_core::ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from(name),
            class_id: name.into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        }
}

    #[test]
    fn plugin_export_sums_serial_and_nested_group_latency_and_tails() {
        let mut project = Project::new("plug-in span", Tempo::default());
        project.tracks.clear();
        let mut audio = Track::new(1, "audio", TrackKind::Audio);
        audio.group_id = Some(3);
        audio.live_inserts = vec![test_insert("a"), test_insert("b")];
        let mut instrument = Track::new(2, "instrument", TrackKind::Midi);
        instrument.live_inserts = vec![test_insert("synth")];
        let mut group = Track::new(3, "bus", TrackKind::Group);
        group.group_id = Some(4);
        group.live_inserts = vec![test_insert("bus-fx")];
        let mut outer = Track::new(4, "outer bus", TrackKind::Group);
        outer.live_inserts = vec![test_insert("outer-fx")];
        project.tracks = vec![audio, instrument, group, outer];

        let reported = HashMap::from([
            ((1, 0), (10, 20)),
            ((1, 1), (30, 40)),
            ((2, 0), (100, 9)),
            ((3, 0), (5, 7)),
            ((4, 0), (2, 3)),
        ]);
        let span = plugin_export_span_with(&project, |track, index| {
            reported.get(&(track, index)).copied()
        }, |_| Ok((0, 0)))
        .unwrap();
        assert_eq!(
            span,
            (
                4 * daw_engine::live_plugin::LIVE_DELAY as u64 + 47,
                70
            )
        );
    }

    #[test]
    fn plugin_export_rejects_an_infinite_tail() {
        let mut project = Project::new("infinite tail", Tempo::default());
        project.tracks.clear();
        let mut audio = Track::new(1, "echo", TrackKind::Audio);
        audio.live_inserts = vec![test_insert("forever")];
        project.tracks.push(audio);
        let err = plugin_export_span_with(&project, |_, _| Some((0, INFINITE_PLUGIN_TAIL)), |_| Ok((0, 0)))
            .unwrap_err();
        assert!(err.contains("infinite tail"), "{err}");
    }

    #[test]
    fn compensated_writer_removes_declared_latency_from_wav_head() {
        let frames: Arc<[StereoFrame]> = vec![
            StereoFrame::ZERO,
            StereoFrame::ZERO,
            StereoFrame::ZERO,
            StereoFrame::ZERO,
            StereoFrame { left: 0.1, right: -0.1 },
            StereoFrame { left: 0.2, right: -0.2 },
            StereoFrame { left: 0.3, right: -0.3 },
        ]
        .into();
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Samples {
                    frames,
                    start_frame: 0,
                },
            ))
            .add_node(NodeSpec::master(MASTER_ID))
            .route(1, MASTER_ID, 1.0);
        let path = std::env::temp_dir().join(format!(
            "rustie-latency-trim-{}.wav",
            std::process::id()
        ));
        render_mix_to_wav_compensated(
            builder.build().unwrap(),
            &ArrangementSchedule::default(),
            3,
            4,
            &path,
            48_000,
            HashMap::new(),
        )
        .unwrap();
        let samples = hound::WavReader::open(&path)
            .unwrap()
            .into_samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(samples, vec![0.1, -0.1, 0.2, -0.2, 0.3, -0.3]);
        let _ = fs::remove_file(path);
    }

    #[test]
    #[ignore = "requires /usr/lib/clap/lsp-plugins.clap and RUSTY_PLUGIN_WORKER"]
    fn real_lsp_enabled_insert_exports_through_arrangement_graph() {
        let dir = std::env::temp_dir().join(format!(
            "rustie-real-lsp-export-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("input.wav");
        let output = dir.join("output.wav");
        write_test_wav(&source, 2, &[0.1, -0.05]);

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("real LSP export", Tempo::default());
        studio.project.tracks.clear();
        studio.selected_track = None;
        studio.import_audio(source);
        let track = studio.selected_track.unwrap();
        studio.project.track_mut(track).unwrap().live_inserts = vec![daw_core::ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/usr/lib/clap/lsp-plugins.clap"),
            class_id: "in.lsp-plug.limiter_stereo".into(),
            enabled: true,
            state: None,
            last_touched: None,
                    sidechain: None,
}];

        let compiled = studio.compiled_plugin_export_graph().unwrap();
        assert!(
            compiled.latency_frames >= daw_engine::live_plugin::LIVE_DELAY as u64
        );
        let schedule = studio.compiled_arrangement_schedule();
        let peak = render_mix_to_wav_compensated(
            compiled.graph,
            &schedule,
            1_024 + compiled.tail_frames,
            compiled.latency_frames,
            &output,
            48_000,
            compiled.runtimes,
        )
        .unwrap();
        assert!(peak > 0.01, "real LSP export peak {peak}");
        let wav = hound::WavReader::open(&output).unwrap();
        assert_eq!(wav.duration(), (1_024 + compiled.tail_frames) as u32);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn offline_export_keeps_two_instances_of_the_same_class() {
        let executed = super::plugin_param_tests::with_fixture(|clap| {
            let dir = std::env::temp_dir().join(format!(
                "rusty-repeated-export-{}", std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            let source = dir.join("input.wav");
            write_test_wav(&source, 2, &[0.1, -0.05]);
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            studio.project = Project::new("Repeated class", Tempo::default());
            let mut track = Track::new(1, "Two instances", TrackKind::Audio);
            track.clips.push(printed_clip(2, source, 0, PPQ));
            for uid in [3, 4] {
                let mut insert = super::plugin_param_tests::fixture_insert(clap.clone());
                insert.uid = uid;
                track.live_inserts.push(insert);
            }
            studio.project.tracks = vec![track];
            let compiled = studio.compiled_plugin_export_graph().unwrap();
            let mut workers: Vec<_> = compiled.runtimes.values().map(|runtime| {
                (runtime.track, runtime.slot, runtime.pid.load(Ordering::Acquire))
            }).collect();
            workers.sort_unstable();
            assert_eq!(workers.len(), 2);
            let [(1, 0, first), (1, 1, second)] = workers.as_slice() else {
                panic!("unexpected offline workers: {workers:?}");
            };
            assert!(*first != 0 && *second != 0 && first != second);
            let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
            stream_export(compiled, &schedule, 0, 4096, false, |_| Ok(())).unwrap();
            fs::remove_dir_all(dir).unwrap();
        });
        assert!(executed, "offline export regression requires the workspace test CLAP and worker");
    }

    #[test]
    #[ignore = "requires LSP CLAP, LV2 Balance and RUSTY_PLUGIN_WORKER"]
    fn mixed_clap_lv2_export_retains_every_worker() {
        const BALANCE_URI: &str = "http://gareus.org/oss/lv2/balance"; // DevSkim: ignore DS137138 - LV2 class identifier, never fetched
        let dir = std::env::temp_dir().join(format!("rusty-mixed-export-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("input.wav");
        write_test_wav(&source, 2, &[0.1, -0.05]);
        let insert = |uid, bundle: &str, class: &str| daw_core::ClapLiveInsert {
            uid,
            bundle: bundle.into(),
            class_id: class.into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        };
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Mixed export", Tempo::default());
        let mut first = Track::new(1, "Mixed", TrackKind::Audio);
        first.clips.push(printed_clip(3, source.clone(), 0, PPQ));
        first.live_inserts = vec![
            insert(4, "/usr/lib/clap/lsp-plugins.clap", "in.lsp-plug.compressor_stereo"),
            insert(5, "/usr/lib/lv2/balance.lv2", BALANCE_URI),
        ];
        let mut second = Track::new(2, "Repeated class", TrackKind::Audio);
        second.clips.push(printed_clip(6, source, 0, PPQ));
        second.live_inserts.push(insert(7, "/usr/lib/lv2/balance.lv2", BALANCE_URI));
        studio.project.tracks = vec![first, second];
        let compiled = studio.compiled_plugin_export_graph().unwrap();
        let mut slots: Vec<_> = compiled.runtimes.values().map(|r| (r.track, r.slot)).collect();
        slots.sort_unstable();
        assert_eq!(slots, [(1, 0), (1, 1), (2, 0)]);
        let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
        let mut peak = 0.0_f32;
        stream_export(compiled, &schedule, 0, 4096, false, |block| {
            for sample in block {
                assert!(sample.is_finite());
                peak = peak.max(sample.abs());
            }
            Ok(())
        }).unwrap();
        assert!(peak > 0.01);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changing_clap_latency_preserves_paced_playback_and_export_positions() {
        super::plugin_param_tests::with_fixture(|clap| {
            const RATE: u32 = 48_000;
            const FRAMES: u64 = 6_400;
            const PULSES: [u64; 4] = [512, 2200, 3300, 4700];
            const DRY_ONLY: u64 = 3968;
            let dir = std::env::temp_dir().join(format!(
                "rusty-dynamic-latency-{}", std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            let mut studio = Studio::with_sample_rate(RATE);
            studio.view = View::Arrangement;
            studio.project = Project::new("dynamic latency", Tempo::default());
            for (name, left) in [("wet", true), ("dry", false)] {
                let path = dir.join(format!("{name}.wav"));
                let mut wav = hound::WavWriter::create(&path, hound::WavSpec {
                    channels: 2, sample_rate: RATE, bits_per_sample: 32,
                    sample_format: hound::SampleFormat::Float,
                }).unwrap();
                for frame in 0..FRAMES {
                    let pulse = if PULSES.contains(&frame) || (!left && frame == DRY_ONLY) {
                        0.125_f32
                    } else { 0.0 };
                    wav.write_sample(if left { pulse } else { 0.0 }).unwrap();
                    wav.write_sample(if left { 0.0 } else { pulse }).unwrap();
                }
                wav.finalize().unwrap();
                studio.add_audio(path);
                if left {
                    let mut insert = super::plugin_param_tests::fixture_insert(clap.clone());
                    insert.class_id = "org.rusty.test.dynamic-latency".into();
                    studio.project.track_mut(studio.selected_track.unwrap()).unwrap().live_inserts.push(insert);
                }
            }

            let schedule = studio.compiled_arrangement_schedule();
            let compiled = studio.compiled_plugin_export_graph().unwrap();
            let output = dir.join("export.wav");
            render_mix_to_wav_compensated(
                compiled.graph, &schedule, FRAMES, compiled.latency_frames, &output, RATE, compiled.runtimes,
            ).unwrap();
            let exported: Vec<f32> = hound::WavReader::open(&output).unwrap()
                .into_samples::<f32>().map(Result::unwrap).collect();
            assert_eq!(exported.len(), FRAMES as usize * 2);
            let impulses = |samples: &[f32]| samples.chunks_exact(2).enumerate()
                .filter(|(_, s)| s[0].abs() > 0.001 || s[1].abs() > 0.001)
                .map(|(i, s)| (i as u64, s[0], s[1])).collect::<Vec<_>>();
            let export = impulses(&exported);
            assert_eq!(export.iter().map(|(p, _, _)| *p).collect::<Vec<_>>(),
                [PULSES[0], PULSES[1], PULSES[2], DRY_ONLY, PULSES[3]]);
            for (frame, left, right) in &export {
                if *frame == DRY_ONLY {
                    assert_eq!(*left, 0.0);
                    assert!(*right > 0.0);
                } else {
                    assert_eq!(left.to_bits(), right.to_bits(), "export at {frame}");
                }
            }

            // A busy machine can miss a real-time block. Such a run says nothing
            // about alignment, so play it again.
            let mut attempts = 0;
            let (played, bridge_delay_blocks) = loop {
                attempts += 1;
                let mut graph = studio.compiled_graph_with_live(true).unwrap();
                graph.set_sequencer(ArrangementSequencer::new(&schedule));
                let (mut controller, mut engine) = daw_engine::create_engine(graph);
                let runtime = studio.live_plugin_runtimes.values().next().unwrap();
                let pid = runtime.pid.load(Ordering::Relaxed);
                controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
                controller.seek_arrangement(0, 1).unwrap();
                controller.immediate(EngineCommand::Play).unwrap();
                let mut played = Vec::new();
                let mut buffer = [0.0; 128 * 2];
                while played.len() < (FRAMES as usize + 1024) * 2 {
                    let before = std::time::Instant::now();
                    engine.process_interleaved(&mut buffer, 2);
                    played.extend_from_slice(&buffer);
                    assert!(engine.playing());
                    assert_eq!(engine.project_frame(), played.len() as u64 / 2);
                    let period = std::time::Duration::from_secs_f64(128.0 / f64::from(RATE));
                    std::thread::sleep(period.saturating_sub(before.elapsed()));
                }
                assert_ne!(pid, 0);
                assert_eq!(runtime.pid.load(Ordering::Relaxed), pid);
                if runtime.missed_blocks.load(Ordering::Relaxed) == 0 {
                    break (played, runtime.bridge_delay_blocks);
                }
                assert!(attempts < 8, "every paced run missed a block");
            };
            let playback = impulses(&played);
            // Normal shared playback adds 256 frames, while the fixture adds
            // another 256 only during its latency-change interval.
            assert_eq!(bridge_delay_blocks * 128, 256);
            assert_eq!(playback.iter().map(|(p, _, _)| *p).collect::<Vec<_>>(),
                [PULSES[0] + 256, PULSES[1] + 512, PULSES[2] + 512, PULSES[3] + 256]);
            for (frame, left, right) in playback {
                assert_eq!(left.to_bits(), right.to_bits(), "playback at {frame}");
            }
            fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn keyed_external_insert_export_matches_paced_playback_alignment() {
        super::plugin_param_tests::with_fixture(|clap| {
            const RATE: u32 = 48_000;
            const FRAMES: u64 = 6_400;
            const PULSES: [u64; 4] = [512, 2_200, 3_300, 4_700];
            let dir = std::env::temp_dir().join(format!(
                "rusty-plugin-sidechain-{}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            let target = dir.join("target.wav");
            let key = dir.join("key.wav");
            let write = |path: &std::path::Path, left: bool| {
                let mut wav = hound::WavWriter::create(path, hound::WavSpec {
                    channels: 2,
                    sample_rate: RATE,
                    bits_per_sample: 32,
                    sample_format: hound::SampleFormat::Float,
                })
                .unwrap();
                for frame in 0..FRAMES {
                    let pulse = if PULSES.contains(&frame) { 0.125_f32 } else { 0.0 };
                    wav.write_sample(if left { pulse } else { 0.0 }).unwrap();
                    wav.write_sample(if left { 0.0 } else { 2.0 * pulse }).unwrap();
                }
                wav.finalize().unwrap();
            };
            write(&target, true);
            write(&key, false);

            let mut studio = Studio::with_sample_rate(RATE);
            studio.view = View::Arrangement;
            studio.project = Project::new("plug-in sidechain", Tempo::default());
            studio.project.tracks.clear();
            studio.add_audio(target);
            let target_id = studio.selected_track.unwrap();
            studio.add_audio(key);
            let key_id = studio.selected_track.unwrap();
            let mut insert = super::plugin_param_tests::fixture_insert(clap);
            insert.class_id = "org.rusty.test.sidechain".into();
            insert.sidechain = Some(daw_core::SidechainConfig::new(key_id));
            studio
                .project
                .track_mut(target_id)
                .unwrap()
                .live_inserts
                .push(insert);
            // The key track is a ghost: heard nowhere, but still drives the
            // plug-in's second input from its post-effects signal.
            studio.project.track_mut(key_id).unwrap().muted = true;

            let schedule = studio.compiled_arrangement_schedule();
            let compiled = studio.compiled_plugin_export_graph().unwrap();
            let output = dir.join("export.wav");
            render_mix_to_wav_compensated(
                compiled.graph,
                &schedule,
                FRAMES,
                compiled.latency_frames,
                &output,
                RATE,
                compiled.runtimes,
            )
            .unwrap();
            let exported: Vec<f32> = hound::WavReader::open(&output)
                .unwrap()
                .into_samples::<f32>()
                .map(Result::unwrap)
                .collect();
            let impulses = |samples: &[f32]| {
                samples
                    .chunks_exact(2)
                    .enumerate()
                    .filter(|(_, s)| s[0].abs() > 0.001 || s[1].abs() > 0.001)
                    .map(|(i, s)| (i as u64, s[0], s[1]))
                    .collect::<Vec<_>>()
            };
            let export = impulses(&exported);
            assert_eq!(
                export.iter().map(|(p, _, _)| *p).collect::<Vec<_>>(),
                PULSES,
                "export pulses must stay on their source frames"
            );
            for (_, left, right) in export {
                assert!((left - 0.125).abs() < 1e-5, "export main {left}");
                assert!((right - 0.5).abs() < 1e-5, "export key {right}");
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
            let mut played = Vec::new();
            let mut buffer = [0.0; 128 * 2];
            while played.len() < (FRAMES as usize + 1024) * 2 {
                let before = std::time::Instant::now();
                engine.process_interleaved(&mut buffer, 2);
                played.extend_from_slice(&buffer);
                let period = std::time::Duration::from_secs_f64(128.0 / f64::from(RATE));
                std::thread::sleep(period.saturating_sub(before.elapsed()));
            }
            let playback = impulses(&played);
            // Shared playback's fixed bridge delay delays every pulse equally;
            // the key travels in the same tagged block as the main signal.
            let delay = studio
                .live_plugin_runtimes
                .values()
                .next()
                .unwrap()
                .bridge_delay_blocks
                * 128;
            assert_eq!(
                playback.iter().map(|(p, _, _)| *p).collect::<Vec<_>>(),
                PULSES.map(|p| p + delay as u64)
            );
            for (_, left, right) in playback {
                assert!((left - 0.125).abs() < 1e-5, "playback main {left}");
                assert!((right - 0.5).abs() < 1e-5, "playback key {right}");
            }

            // A dropped key must become silence, never a replay of the last
            // key block through an adopted worker. Check both NONE and a
            // persisted source whose track no longer exists.
            let mut render_key = |source: Option<u64>| {
                studio.project.track_mut(target_id).unwrap().live_inserts[0].sidechain =
                    source.map(daw_core::SidechainConfig::new);
                let compiled = studio.compiled_plugin_export_graph().unwrap();
                let path = dir.join("key-check.wav");
                render_mix_to_wav_compensated(
                    compiled.graph,
                    &schedule,
                    FRAMES,
                    compiled.latency_frames,
                    &path,
                    RATE,
                    compiled.runtimes,
                )
                .unwrap();
                let samples: Vec<f32> = hound::WavReader::open(&path)
                    .unwrap()
                    .into_samples::<f32>()
                    .map(Result::unwrap)
                    .collect();
                impulses(&samples)
            };
            assert!(
                render_key(None).iter().all(|(_, _, right)| right.abs() < 1e-5),
                "NONE must send a silent key"
            );
            assert!(
                render_key(Some(999))
                    .iter()
                    .all(|(_, _, right)| right.abs() < 1e-5),
                "a missing source must send a silent key"
            );
            fs::remove_dir_all(dir).unwrap();
        });
    }

    /// Export of a real LSP CLAP limiter matches a paced playback capture
    /// of the same project once playback's plug-in latency is removed.
    #[test]
    #[ignore = "requires /usr/lib/clap/lsp-plugins.clap and RUSTY_PLUGIN_WORKER"]
    fn real_lsp_export_matches_paced_playback_capture() {
        const RATE: u32 = 48_000;
        const FRAMES: u64 = 24_000;
        let dir = std::env::temp_dir().join(format!(
            "rustie-real-lsp-parity-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("sine.wav");
        let output = dir.join("export.wav");
        {
            let mut wav = hound::WavWriter::create(
                &source,
                hound::WavSpec {
                    channels: 2,
                    sample_rate: RATE,
                    bits_per_sample: 32,
                    sample_format: hound::SampleFormat::Float,
                },
            )
            .unwrap();
            for n in 0..FRAMES {
                // Loud enough that the limiter is actually working.
                let s = 0.9 * (std::f32::consts::TAU * 220.0 * n as f32 / RATE as f32).sin();
                wav.write_sample(s).unwrap();
                wav.write_sample(-s).unwrap();
            }
            wav.finalize().unwrap();
        }
        let mut studio = Studio::with_sample_rate(RATE);
        studio.view = View::Arrangement;
        studio.project = Project::new("real LSP parity", Tempo::default());
        studio.project.tracks.clear();
        studio.selected_track = None;
        studio.import_audio(source);
        let track = studio.selected_track.unwrap();
        studio.project.track_mut(track).unwrap().live_inserts = vec![daw_core::ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/usr/lib/clap/lsp-plugins.clap"),
            class_id: "in.lsp-plug.limiter_stereo".into(),
            enabled: true,
            state: None,
            last_touched: None,
                    sidechain: None,
}];
        let schedule = studio.compiled_arrangement_schedule();

        let compiled = studio.compiled_plugin_export_graph().unwrap();
        render_mix_to_wav_compensated(
            compiled.graph,
            &schedule,
            FRAMES,
            compiled.latency_frames,
            &output,
            RATE,
            compiled.runtimes,
        )
        .unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&output)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect();

        // Playback: realtime bridge, device-sized callbacks paced at real time
        // so the worker is never starved into its dry fallback.
        let mut graph = studio.compiled_graph_with_live(true).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let runtime = studio.live_plugin_runtimes.values().next().unwrap();
        // One worker block per callback so the graph's last delay applies
        // to the entire callback, even when LSP changes latency after startup.
        let block = daw_engine::live_plugin::LIVE_BLOCK;
        let block_time = std::time::Duration::from_secs_f64(block as f64 / f64::from(RATE));
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; block * 2];
        let mut delays = HashSet::new();
        let max_callbacks = (FRAMES as usize + RATE as usize).div_ceil(block);
        for callback in 0..max_callbacks {
            let started = std::time::Instant::now();
            engine.process_interleaved(&mut buffer, 2);
            let delay = engine.graph().node_output_latency(MASTER_ID).unwrap() as usize;
            delays.insert(delay);
            for (offset, frame) in buffer.chunks_exact(2).enumerate() {
                let Some(position) = (callback * block + offset).checked_sub(delay) else {
                    continue;
                };
                if position >= FRAMES as usize {
                    break;
                }
                let index = position * 2;
                if index >= played.len() {
                    played.resize(index, 0.0);
                    played.extend_from_slice(frame);
                }
            }
            if played.len() == exported.len() {
                break;
            }
            if let Some(rest) = block_time.checked_sub(started.elapsed()) {
                std::thread::sleep(rest);
            }
        }
        assert_eq!(runtime.missed_blocks.load(Ordering::Relaxed), 0);
        assert_eq!(exported.len(), played.len());

        let peak = exported.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.1, "export is silent: peak {peak}");
        let worst = exported
            .iter()
            .zip(played)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        println!("LSP limiter parity: delays {delays:?}, peak {peak:.4}, max diff {worst:.2e}");
        assert!(worst < 1e-4, "export and playback differ by {worst}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "requires official Surge XT VST3 in RUSTIE_SURGE_VST3 and RUSTY_PLUGIN_WORKER"]
    fn real_surge_vst3_instrument_export_includes_reported_tail() {
        let bundle = std::env::var_os("RUSTIE_SURGE_VST3")
            .map(PathBuf::from)
            .expect("RUSTIE_SURGE_VST3 must name Surge XT.vst3");
        let class_id = std::env::var("RUSTIE_SURGE_VST3_CLASS")
            .unwrap_or_else(|_| "ABCDEF019182FAEB566D624153675854".into());
        let output = std::env::temp_dir().join(format!(
            "rustie-surge-vst3-export-{}.wav",
            std::process::id()
        ));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Surge VST3 export", Tempo::default());
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Surge", TrackKind::Midi);
        track.live_inserts.push(daw_core::ClapLiveInsert {
            uid: 0,
            bundle,
            class_id,
            enabled: true,
            state: None,
            last_touched: None,
                    sidechain: None,
});
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip {
                notes: vec![MidiNote { expression: None,
                    step: Default::default(),
                    pitch: 60,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ / 2),
                    velocity: 100,
                    muted: false,
                }],
                ..Default::default()
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(track);

        let schedule = studio.compiled_arrangement_schedule();
        let compiled = studio.compiled_plugin_export_graph().unwrap();
        assert_eq!(compiled.tail_frames, 96_000);
        let song_frames = studio.tick_to_frame(PPQ);
        let output_frames = song_frames + compiled.tail_frames;
        let peak = render_mix_to_wav_compensated(
            compiled.graph,
            &schedule,
            output_frames,
            compiled.latency_frames,
            &output,
            48_000,
            compiled.runtimes,
        )
        .unwrap();
        assert!(peak > 0.001, "Surge VST3 export peak {peak}");
        let wav = hound::WavReader::open(&output).unwrap();
        assert_eq!(u64::from(wav.duration()), output_frames);
        let _ = fs::remove_file(output);
    }

    /// Tonal playback and the real offline export path must match from frame zero.
    #[test]
    fn tonal_warped_clip_export_matches_playback() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project.tracks.retain(|track| track.kind != TrackKind::Midi);
        let dir = std::env::temp_dir().join(format!("rusty-tonal-parity-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
        for i in 0..256_000 {
            let phase = i % 32_000;
            let click = if phase < 48 {
                0.8 * (1.0 - phase as f32 / 64.0)
            } else {
                0.0
            };
            writer.write_sample(click).unwrap();
        }
        writer.finalize().unwrap();
        studio.decode_cached(&wav).unwrap();
        let mut track = Track::new(91, "TONE", TrackKind::Audio);
        track.clips.push(Clip {
            id: 700,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ * 8),
            kind: ClipKind::Audio(daw_core::AudioClip {
                source: wav.clone(),
                warped: false,
                warp: Some(daw_core::WarpSettings {
                    mode: daw_core::WarpMode::Tonal,
                    follow_tempo: false,
                    source_bpm: None,
                    stretch_ratio: Some(1.0),
                    pitch_semitones: 2.0,
                    fine_cents: 0.0,
                    formant_preserve: false,
                    map: Some(daw_core::WarpMap {
                        sample_rate: 48_000,
                        anchors: vec![
                            daw_core::WarpAnchor { source_frame: 0, tick: 0 },
                            daw_core::WarpAnchor { source_frame: 64_000, tick: 2_880 },
                            daw_core::WarpAnchor { source_frame: 128_000, tick: 4_161 },
                            daw_core::WarpAnchor { source_frame: 256_000, tick: 7_680 },
                        ],
                    }),
                    engine_rev: daw_core::WARP_ENGINE_REV,
                }),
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
        });
        studio.project.tracks.push(track);
        studio.next_id = 1_000;
        let frames: u64 = 192_000;

        let schedule = studio.compiled_arrangement_schedule();
        let compiled = studio.compiled_plugin_export_graph().unwrap();
        let rendered = dir.join("mapped-mix.wav");
        render_mix_to_wav_compensated(compiled.graph, &schedule, frames, compiled.latency_frames,
            &rendered, 48_000, compiled.runtimes).unwrap();
        let exported = hound::WavReader::open(rendered).unwrap().into_samples::<f32>()
            .collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(
            studio
                .project
                .tempo_map
                .sample_frame_at(MusicalTime::from_ticks(1_920), 48_000)
                .unwrap(),
            48_000,
            "the original tick 1920 marker corresponds to output frame 48000"
        );
        assert_eq!(
            studio
                .project
                .tempo_map
                .sample_frame_at(MusicalTime::from_ticks(2_880), 48_000)
                .unwrap(),
            72_000,
            "the moved tick 2880 marker corresponds to output frame 72000"
        );
        let window_peak = |range: std::ops::Range<u64>| {
            range
                .map(|frame| exported[frame as usize * 2].abs())
                .fold(0.0_f32, f32::max)
        };
        let moved_knot_peak = (69_000_u64..75_000)
            .max_by(|a, b| {
                exported[*a as usize * 2]
                    .abs()
                    .total_cmp(&exported[*b as usize * 2].abs())
            })
            .unwrap();
        let moved_peak = window_peak(69_000..75_000);
        let old_location_peak = window_peak(45_000..51_000);
        assert!(
            moved_knot_peak.abs_diff(72_000) <= 1_000,
            "moved source frame 64000 to tick 2880; strongest rendered transient was at {moved_knot_peak}, expected near 72000"
        );
        assert!(
            old_location_peak < moved_peak * 0.5,
            "the transient remained near its old 48000-frame target: old peak {old_location_peak}, moved peak {moved_peak}"
        );
        let fixed_peak = (101_000_usize..107_000)
            .max_by(|a,b| exported[a * 2].abs().total_cmp(&exported[b * 2].abs())).unwrap();
        assert!(exported[fixed_peak * 2].abs() > 0.01 && fixed_peak.abs_diff(104_025) <= 1_000,
            "unchanged source frame 128000 targeted 104025, measured {fixed_peak}");
        println!("WARP_MARKER fixed_expected=104025 fixed_measured={fixed_peak} expected=72000 measured={moved_knot_peak} old_window_peak={old_location_peak} moved_window_peak={moved_peak}");

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 441 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
            std::thread::sleep(std::time::Duration::from_micros(9_188));
        }
        played.truncate(exported.len());
        assert!(exported.iter().any(|s| s.abs() > 1e-4), "the Tonal clip is silent");
        let first = exported.iter().zip(&played).position(|(a, b)| a != b);
        assert_eq!(first, None, "Tonal export and playback differ");
        let _ = fs::remove_dir_all(dir);
    }

    /// An unsupported speed must not silently shift the saved source anchors.
    #[test]
    fn saved_map_above_the_warp_speed_limit_refuses_render_without_moving_anchors() {
        let project = Project::new("over cap", Tempo::from_bpm(120.0).unwrap());
        let mut audio = daw_core::AudioClip::new(PathBuf::from("fast.wav"));
        let map = daw_core::WarpMap {
            sample_rate: 48_000,
            anchors: vec![
                daw_core::WarpAnchor { source_frame: 0, tick: 0 },
                // 220000 source frames over 48000 output frames: 4.58x.
                daw_core::WarpAnchor { source_frame: 220_000, tick: 1_920 },
                daw_core::WarpAnchor { source_frame: 300_000, tick: 7_680 },
            ],
        };
        audio.warp = Some(daw_core::WarpSettings {
            mode: daw_core::WarpMode::Tonal,
            follow_tempo: false,
            source_bpm: None,
            stretch_ratio: Some(1.0),
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            formant_preserve: false,
            map: Some(map),
            engine_rev: daw_core::WARP_ENGINE_REV,
        });
        let clip = Clip {
            id: 83,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(7_680),
            kind: ClipKind::Audio(audio),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let timeline = daw_core::time::TempoTimeline::new(&project.tempo_map, 48_000).unwrap();
        let placement = daw_engine::LaneClipPlacement {
            start_frame: 0,
            end_frame: timeline.frame_at_tick(7_680),
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames: 0,
            crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            play: daw_engine::ClipPlayback::new(false, 1.0),
        };
        let warp = match &clip.kind {
            ClipKind::Audio(audio) => audio.stretch_settings().unwrap(),
            _ => unreachable!(),
        };
        let error = compile_warp_map(warp, &clip, placement, 300_000, &project, 48_000)
            .expect_err("fast segments must be rejected");
        assert!(error.contains("supported range"), "{error}");
        let anchors = &warp.map.as_ref().unwrap().anchors;
        assert_eq!(anchors[1].source_frame, 220_000);
        assert_eq!(anchors[2].source_frame, 300_000);
    }

    #[test]
    fn compiled_warp_schedule_covers_tempo_ramps_and_off_quantum_knots() {
        let mut project = Project::new("ramped map", Tempo::from_bpm(90.0).unwrap());
        project
            .tempo_map
            .insert(MusicalTime::from_ticks(3_840), Tempo::from_bpm(120.0).unwrap())
            .unwrap();
        assert!(project.tempo_map.set_ramp(MusicalTime::ZERO, true));
        let mut audio = daw_core::AudioClip::new(PathBuf::from("ramped.wav"));
        let map = daw_core::WarpMap {
            sample_rate: 48_000,
            anchors: vec![
                daw_core::WarpAnchor { source_frame: 0, tick: 0 },
                daw_core::WarpAnchor { source_frame: 64_000, tick: 1_921 },
                daw_core::WarpAnchor { source_frame: 256_000, tick: 7_680 },
            ],
        };
        audio.warp = Some(daw_core::WarpSettings {
            mode: daw_core::WarpMode::Tonal,
            follow_tempo: false,
            source_bpm: None,
            stretch_ratio: Some(1.0),
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            formant_preserve: false,
            map: Some(map),
            engine_rev: daw_core::WARP_ENGINE_REV,
        });
        let clip = Clip {
            id: 82,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(7_680),
            kind: ClipKind::Audio(audio),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let timeline = daw_core::time::TempoTimeline::new(&project.tempo_map, 48_000).unwrap();
        let placement = daw_engine::LaneClipPlacement {
            start_frame: 0,
            end_frame: timeline.frame_at_tick(7_680),
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames: 0,
            crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            play: daw_engine::ClipPlayback::new(false, 1.0),
        };
        let warp = match &clip.kind {
            ClipKind::Audio(audio) => audio.stretch_settings().unwrap(),
            _ => unreachable!(),
        };
        let schedule = compile_warp_map(warp, &clip, placement, 256_000, &project, 48_000)
            .unwrap()
            .unwrap();
        let knot_frame = timeline.frame_at_tick(1_921);
        let knot = schedule
            .points()
            .iter()
            .find(|point| point.output_frame == knot_frame)
            .unwrap();
        assert_ne!(knot_frame % 64, 0);
        assert_eq!(knot.source_frame, 64_000);
        assert_eq!(schedule.end_frame(), placement.end_frame);
        let ramp_end = timeline.frame_at_tick(3_840);
        let ramp_points = schedule
            .points()
            .windows(2)
            .filter(|pair| pair[1].output_frame <= ramp_end)
            .collect::<Vec<_>>();
        assert!(ramp_points.len() > 100, "tempo ramp should be subdivided into render quanta");
        let first = &ramp_points[0];
        let last = ramp_points.last().unwrap();
        let first_speed = (first[1].source_frame - first[0].source_frame) as f64
            / (first[1].output_frame - first[0].output_frame) as f64;
        let last_speed = (last[1].source_frame - last[0].source_frame) as f64
            / (last[1].output_frame - last[0].output_frame) as f64;
        assert!((first_speed - last_speed).abs() > 0.01);

        let mut shifted = clip.clone();
        let ClipKind::Audio(audio) = &mut shifted.kind else { unreachable!() };
        audio.placement_offset_ns = 1_000_000;
        audio.source_offset_frames = 48_000;
        let settings = audio.warp.as_mut().unwrap();
        for anchor in &mut settings.map.as_mut().unwrap().anchors { anchor.source_frame += 48_000; }
        let mut switched = Studio::with_sample_rate(44_100);
        switched.project = project.clone();
        let ClipKind::Audio(audio) = &shifted.kind else { unreachable!() };
        let shifted_placement = switched.arrangement_audio_placement(&shifted, audio).unwrap();
        assert_eq!(shifted_placement.source_offset_frames, 44_100);
        assert_eq!(shifted_placement.start_frame, 44);
        let shifted_map = compile_warp_map(audio.warp.as_ref().unwrap(), &shifted, shifted_placement,
            500_000, &project, 44_100).unwrap().unwrap();
        assert_eq!(shifted_map.points()[0].source_frame, 44_100);
        assert_eq!(shifted_map.end_frame(), shifted_placement.end_frame - shifted_placement.start_frame);

        let mut follow = warp.clone();
        follow.map = None;
        follow.follow_tempo = true;
        follow.source_bpm = Some(90.0);
        let followed = compile_warp_map(&follow, &clip, placement, 256_000, &project, 48_000)
            .unwrap()
            .unwrap();
        assert_eq!(followed.points().first().unwrap().source_frame, 0);
        assert_eq!(followed.points().last().unwrap().source_frame, 256_000);
        assert!(followed.points().len() > 100, "tempo following must use the ramp schedule");
    }

    #[test]
    fn flanger_through_zero_latency_is_trimmed_and_matches_playback() {
        fn export_and_play(studio: &mut Studio, frames: u64) -> (Vec<f32>, Vec<f32>, u64) {
            let schedule = studio.compiled_arrangement_schedule();
            let mut graph = studio.compiled_graph_with_live(false).unwrap();
            let latency = graph.node_output_latency(MASTER_ID).unwrap_or(0);
            let offline = studio.compiled_plugin_export_graph().unwrap();
            assert_eq!(offline.latency_frames, latency, "export and graph latency agree");
            let mut exported = Vec::new();
            stream_export(offline, &schedule, 0, frames, false, |samples| {
                exported.extend_from_slice(samples);
                Ok(())
            })
            .unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller
                .immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 })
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
            (exported, played[skip..].to_vec(), latency)
        }

        for rate in [44_100, 48_000, 96_000] {
            let (mut studio, _) = automated_studio();
            studio.sample_rate = rate;
            studio.project.metronome_enabled = false;
            studio.project.track_mut(91).unwrap().automation.clear();
            let frames = 4_096;
            studio.project.track_mut(91).unwrap().effects.clear();
            let (baseline, baseline_played, latency) = export_and_play(&mut studio, frames);
            assert_eq!(latency, 0);
            assert_eq!(baseline, baseline_played);
            assert!(baseline.iter().any(|sample| sample.abs() > 0.001));

            let mut bypassed = BuiltinEffect::new(BuiltinEffectKind::Flanger);
            bypassed.enabled = false;
            studio.project.track_mut(91).unwrap().effects = vec![bypassed];
            let (exported, played, latency) = export_and_play(&mut studio, frames);
            assert_eq!(latency, 0);
            assert_eq!(exported, baseline, "bypass equals input at {rate}");
            assert_eq!(exported, played);

            let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
            flanger.beat.flanger.through_zero = true;
            flanger.beat.flanger.depth = 1.0;
            flanger.beat.flanger.feedback = 0.95;
            flanger.beat.flanger.delay_ms = 10.0;
            flanger.wet = 0.0;
            studio.project.track_mut(91).unwrap().effects = vec![flanger.clone()];
            let reference = daw_engine::beat_effects::flanger_reference_frames(rate) as u64;
            let (exported, played, latency) = export_and_play(&mut studio, frames);
            assert_eq!(latency, reference, "through-zero latency at {rate}");
            assert_eq!(exported, baseline, "zero mix is aligned dry at {rate}");
            assert_eq!(exported, played);

            // Active synced through-zero sweep: export trims the declared
            // latency and matches live playback sample for sample.
            flanger.wet = 1.0;
            flanger.beat.flanger.depth = 0.8;
            flanger.beat.flanger.feedback = 0.7;
            flanger.beat.flanger.delay_ms = 8.0;
            flanger.beat.flanger.sync = daw_core::LfoSync::L4;
            studio.project.track_mut(91).unwrap().effects = vec![flanger.clone()];
            let (exported, played, latency) = export_and_play(&mut studio, frames);
            assert_eq!(latency, reference);
            assert_ne!(exported, baseline, "through-zero sweep changes the sound");
            assert_eq!(exported, played, "through-zero export parity at {rate}");

            // Normal mode reports no latency and also matches playback.
            flanger.beat.flanger.through_zero = false;
            flanger.beat.flanger.delay_ms = 4.0;
            studio.project.track_mut(91).unwrap().effects = vec![flanger];
            let (exported, played, latency) = export_and_play(&mut studio, frames);
            assert_eq!(latency, 0);
            assert_ne!(exported, baseline);
            assert_eq!(exported, played, "normal flanger export parity at {rate}");
        }
    }

    #[test]
    fn modulation_settings_and_automation_match_export_after_save_and_reopen() {
        let (mut studio, _) = automated_studio();
        studio.project.metronome_enabled = false;
        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger.beat.flanger.sync = daw_core::LfoSync::L8;
        flanger.beat.flanger.depth = 0.75;
        flanger.beat.flanger.delay_ms = 6.5;
        flanger.beat.flanger.feedback = -0.8;
        flanger.beat.flanger.through_zero = true;
        flanger.wet = 0.65;
        let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        phaser.beat.phaser.stages = 11;
        phaser.beat.phaser.sync = daw_core::LfoSync::L4;
        phaser.beat.phaser.depth = 0.85;
        phaser.beat.phaser.centre_hz = 2_400.0;
        phaser.beat.phaser.feedback = 0.7;
        phaser.beat.phaser.stereo_deg = 135.0;
        phaser.wet = 0.55;
        let mut pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        pan.beat.auto_pan.mode = daw_core::AutoPanMode::Tremolo;
        pan.beat.auto_pan.shape = daw_core::ModShape::Saw;
        pan.beat.auto_pan.sync = daw_core::LfoSync::L16;
        pan.beat.auto_pan.rate_hz = 3.25;
        pan.beat.auto_pan.depth = 0.9;
        pan.beat.auto_pan.phase_deg = 270.0;
        let flanger_uid = flanger.uid;
        let track = studio.project.track_mut(91).unwrap();
        track.effects = vec![flanger.clone(), phaser.clone(), pan.clone()];
        let mut lane = AutomationLane::new(AutomationTarget::DeviceParam {
            device_uid: flanger_uid,
            param: daw_core::EffectParam::FlangerFeedback as u16,
        });
        lane.set_point(MusicalTime::ZERO, 0.3);
        lane.set_point(MusicalTime::from_ticks(2 * PPQ), 0.7);
        track.automation.push(lane);

        let saved = daw_core::project_to_json(&studio.project, true).unwrap();
        let loaded = daw_core::load_project_bytes(&saved).unwrap();
        assert_eq!(loaded.file_version, daw_core::CURRENT_SCHEMA_VERSION);
        assert!(loaded.read_only.is_none());
        {
            let reopened_track = loaded.project.tracks.iter().find(|track| track.id == 91).unwrap();
            assert_eq!(reopened_track.effects.len(), 3);
            assert_eq!(reopened_track.effects[0].kind, BuiltinEffectKind::Flanger);
            assert_eq!(reopened_track.effects[0].beat.flanger, flanger.beat.flanger);
            assert_eq!(reopened_track.effects[0].wet, flanger.wet);
            assert_eq!(reopened_track.effects[1].kind, BuiltinEffectKind::Phaser);
            assert_eq!(reopened_track.effects[1].beat.phaser, phaser.beat.phaser);
            assert_eq!(reopened_track.effects[1].wet, phaser.wet);
            assert_eq!(reopened_track.effects[2].kind, BuiltinEffectKind::AutoPan);
            assert_eq!(reopened_track.effects[2].beat.auto_pan, pan.beat.auto_pan);
            assert!(reopened_track.automation.iter().any(|lane| {
                lane.target == AutomationTarget::DeviceParam {
                    device_uid: flanger_uid,
                    param: daw_core::EffectParam::FlangerFeedback as u16,
                }
            }));
        }
        let mut reopened = Studio::with_sample_rate(48_000);
        reopened.view = View::Arrangement;
        reopened.project = loaded.project;
        let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
        assert_eq!(
            reopened
                .compiled_graph_with_live(false)
                .unwrap()
                .node_output_latency(MASTER_ID),
            Some(reference)
        );
        let frames = studio.tick_to_frame(2 * PPQ);
        let before = std::env::temp_dir().join(format!(
            "rusty-mod-reopen-before-{}.wav",
            std::process::id()
        ));
        let after = std::env::temp_dir().join(format!(
            "rusty-mod-reopen-after-{}.wav",
            std::process::id()
        ));
        let schedule = studio.compiled_arrangement_schedule();
        render_mix_to_wav(
            studio.compiled_graph_with_live(false).unwrap(),
            &schedule,
            frames,
            &before,
            48_000,
        )
        .unwrap();
        let reopened_schedule = reopened.compiled_arrangement_schedule();
        render_mix_to_wav(
            reopened.compiled_graph_with_live(false).unwrap(),
            &reopened_schedule,
            frames,
            &after,
            48_000,
        )
        .unwrap();
        assert_eq!(fs::read(&before).unwrap(), fs::read(&after).unwrap());
        let _ = fs::remove_file(before);
        let _ = fs::remove_file(after);
    }
}

#[test]
fn legacy_sixteen_pad_song_renders() {
    // The same old project and export probe run on upstream and the candidate.
    let bytes = include_bytes!("test_data/legacy-sixteen.rusty");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = daw_core::migrate::load_project_bytes(bytes).unwrap().project;
    let schedule = studio.compiled_arrangement_schedule();
    let frames = studio.tick_to_frame(8 * PPQ);
    let mut pcm = Vec::new();
    stream_export(studio.compiled_plugin_export_graph().unwrap(), &schedule, 0, frames, false, |block| {
        pcm.extend_from_slice(block);
        Ok(())
    }).unwrap();
    assert_eq!(pcm.len(), frames as usize * 2);
    assert!(pcm.iter().any(|sample| sample.abs() > 0.02));
    if let Some(path) = std::env::var_os("RUSTY_LEGACY_PCM") {
        let bytes: Vec<u8> = pcm.iter().flat_map(|sample| sample.to_bits().to_le_bytes()).collect();
        std::fs::write(path, bytes).unwrap();
    }
    let mut graph = studio.compiled_graph_with_live(true).unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&schedule));
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut block = [0.0; 256];
    for expected in pcm.chunks(block.len()) {
        engine.process_interleaved(&mut block[..expected.len()], 2);
        assert!(block.iter().zip(expected).all(|(a, b)| a.to_bits() == b.to_bits()));
    }
}

#[test]
fn drum_pad_output_survives_editor_assignment_save_and_reopen() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = daw_core::migrate::load_project_bytes(include_bytes!("test_data/legacy-sixteen.rusty"))
        .unwrap().project;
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
        }).unwrap();
        samples
    };
    studio.project.track_mut(id).unwrap().volume = 0.25;
    let before = render(&mut studio);
    let saved = daw_core::migrate::project_to_json(&studio.project, false).unwrap();
    studio.project = daw_core::migrate::load_project_bytes(&saved).unwrap().project;
    let rack = studio.project.tracks[0].instrument.as_ref().unwrap().drum_rack.as_ref().unwrap();
    assert_eq!(rack.output_track(DrumBank::A, 1), Some(id));
    assert_eq!(render(&mut studio), before);
    studio.project.track_mut(id).unwrap().volume = 0.0;
    assert_ne!(render(&mut studio), before, "the assigned strip controls the pad");
    studio.remove_track_confirmed(id);
    let rack = studio.project.tracks[0].instrument.as_ref().unwrap().drum_rack.as_ref().unwrap();
    assert_eq!(rack.output_track(DrumBank::A, 1), None);
}

#[test]
fn member_channel_expression_matches_playback_and_export() {
    use daw_core::model::{NoteExpression, NoteExpressionPoint};
    use daw_core::{BuiltinInstrument, Clip, ClipKind, MidiClip, MidiNote, MusicalTime, PPQ, Project, Tempo, Track, TrackKind};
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
                    NoteExpressionPoint { tick: 0, value: 8192 },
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
            .immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 })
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
        assert_eq!(exported, played, "replay and export agree for {first}/{second}");
        assert_ne!(exported, baseline_exported, "member channels are audible and isolated");
    }
}
