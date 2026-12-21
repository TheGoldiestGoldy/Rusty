// SPDX-License-Identifier: GPL-3.0-or-later
// Arrangement track renders use the existing offline sequencer and isolated
// plug-in workers. The project is edited only after the WAV is complete.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackPrint {
    Bounce,
    BounceSelection,
    Freeze,
    /// Render the selected clips' lane (no track effects) into one clip.
    Consolidate,
}

struct TrackPrintJob {
    result: export_mpsc::Receiver<Result<TrackPrintSpan, String>>,
    original: Project,
    project_path: PathBuf,
    wav: PathBuf,
    track: u64,
    purpose: TrackPrint,
    /// Source clips replaced when `purpose` is Consolidate.
    selection: Vec<u64>,
    start_tick: i64,
    end_tick: i64,
    rate: u32,
}

struct TrackPrintSpan {
    first_audible_frame: Option<u64>,
    last_audible_end: u64,
    frames: u64,
}

fn track_print_menu(ui: &mut egui::Ui, track: &Track, action: &mut Option<TrackAction>) {
    if !matches!(
        track.kind,
        TrackKind::Audio | TrackKind::Midi | TrackKind::Group
    ) {
        return;
    }
    if !track.take_lanes.is_empty() {
        if ui.button(if track.take_lanes_collapsed { "show take lanes" } else { "hide take lanes" })
            .help("TAKE LANES", "show or hide the loop-recorded takes under this track.")
            .clicked()
        {
            *action = Some(TrackAction::ToggleTakeLanes(track.id));
            ui.close();
        }
        if track.clips.iter().any(|clip| clip.take_id.is_some())
            && ui.button("flatten comp")
                .help("FLATTEN COMP", "render the comp into one new audio clip. the takes and their files stay; undo restores the comp.")
                .clicked()
        {
            *action = Some(TrackAction::FlattenComp(track.id));
            ui.close();
        }
    }
    ui.menu_button("render track", |ui| { eg_menu_body(ui);
        if ui.button("bounce to new audio track")
            .help("BOUNCE", "render the device chain before the fader and mute the original track.")
            .clicked()
        {
            *action = Some(TrackAction::Print(track.id, TrackPrint::Bounce));
            ui.close();
        }
        if ui.button("bounce selection to new track")
            .help("BOUNCE SELECTION", "render the selected clips’ time range, or use the arrangement loop bracket.")
            .clicked()
        {
            *action = Some(TrackAction::Print(track.id, TrackPrint::BounceSelection));
            ui.close();
        }
        if track.frozen.is_some() {
            if ui.button("unfreeze")
                .help("UNFREEZE", "restore the arrangement track's devices and original clips.")
                .clicked()
            {
                *action = Some(TrackAction::Unfreeze(track.id));
                ui.close();
            }
            if ui.button("flatten to audio")
                .help("FLATTEN", "replace the arrangement clips and devices with the frozen audio. undo restores them.")
                .clicked()
            {
                *action = Some(TrackAction::Flatten(track.id));
                ui.close();
            }
        } else if track.kind != TrackKind::Group && ui.button("freeze")
            .help("FREEZE", "use a rendered file for arrangement playback while keeping the original clips and devices for unfreeze.")
            .clicked()
        {
            *action = Some(TrackAction::Print(track.id, TrackPrint::Freeze));
            ui.close();
        }
    });
}

fn group_print_descendants(project: &Project, id: u64) -> HashSet<u64> {
    project.tracks.iter()
        .filter(|track| project.group_ancestors(track).any(|group| group.id == id))
        .map(|track| track.id)
        .collect()
}

fn make_track_print_project(project: &Project, id: u64) -> Result<Project, String> {
    let source = project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .ok_or("the source track was removed")?;
    let descendants = group_print_descendants(project, id);
    let includes = |track: u64| track == id || descendants.contains(&track);
    for track in &project.tracks {
        if project.has_drum_pad_output(track, |destination| {
            includes(track.id) != includes(destination)
                && project.tracks.iter().any(|bus| bus.id == destination
                    && matches!(bus.kind, TrackKind::Group | TrackKind::Return))
        }) {
            return Err(format!(
                "'{}' has a drum pad output across this render boundary. export the full mix or return the pad to its rack.",
                track.name
            ));
        }
    }
    let mut render = project.clone();
    render
        .tracks
        .retain(|track| track.id == id || descendants.contains(&track.id));
    for (target, _, key) in resolved_sidechains(project) {
        if let Some(track) = render
            .tracks
            .iter()
            .find(|track| track.id == target && track.frozen.is_none())
            && !render.tracks.iter().any(|candidate| candidate.id == key)
        {
            return Err(format!(
                "'{}' uses a sidechain from outside the rendered track or group",
                track.name
            ));
        }
    }
    for track in &mut render.tracks {
        track.armed = false;
        if source.kind != TrackKind::Group {
            track.solo = false;
        }
        track.sends.clear();
        if track.id == id {
            track.group_id = None;
            track.muted = false;
            track.volume = 1.0;
            track.pan = 0.0;
            track.automation.retain(|lane| {
                !matches!(
                    lane.target,
                    AutomationTarget::Volume | AutomationTarget::Pan
                )
            });
        }
    }
    render.master = Default::default();
    render.metronome_enabled = false;
    Ok(render)
}

fn open_track_print_wav(
    directory: &Path,
    name: &str,
    purpose: TrackPrint,
) -> Result<(PathBuf, fs::File), String> {
    let safe_name = export_media_name(name, 224);
    fs::create_dir_all(directory)
        .map_err(|error| format!("create project media folder: {error}"))?;
    let stem = match purpose {
        TrackPrint::Freeze => format!(".{safe_name} freeze"),
        TrackPrint::Consolidate => format!("{safe_name} consolidated"),
        TrackPrint::Bounce | TrackPrint::BounceSelection => format!("{safe_name} bounce"),
    };
    for index in 1.. {
        let path = directory.join(format!("{stem} {index}.wav"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("create render file: {error}")),
        }
    }
    Err("no available render file name".into())
}

impl Studio {
    fn frozen_media_path(&self, frozen: &daw_core::model::FrozenRender) -> PathBuf {
        if frozen.path.is_absolute() {
            return frozen.path.clone();
        }
        self.project_path
            .as_ref()
            .and_then(|path| path.parent())
            .map_or_else(
                || frozen.path.clone(),
                |directory| directory.join(&frozen.path),
            )
    }

    fn frozen_end_frame(&mut self, paths: Vec<PathBuf>) -> Result<u64, String> {
        let mut end = 0;
        for path in paths {
            self.decode_cached(&path)?;
            end = end.max(self.media[&path].frames());
        }
        Ok(end)
    }

    fn print_track(&mut self, id: u64, purpose: TrackPrint) -> Result<(), String> {
        if self.track_print_job.is_some()
            || self.export_job.is_some()
            || self.recorder.is_some()
            || self.midi_take.is_some()
        {
            return Err("finish recording or the current render first".into());
        }
        let project_path = self
            .project_path
            .clone()
            .ok_or("save the project before rendering a track")?;
        let source = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .ok_or("the source track was removed")?;
        if purpose == TrackPrint::Freeze {
            if source.frozen.is_some() || !matches!(source.kind, TrackKind::Audio | TrackKind::Midi)
            {
                return Err("select an unfrozen audio or midi track".into());
            }
            // In the current Audio plug-in graph the fader precedes external
            // inserts. A non-unity fader there cannot be moved after them.
            if source.kind == TrackKind::Audio
                && source.live_inserts.iter().any(|insert| insert.enabled)
                && (source.volume != 1.0
                    || source.pan != 0.0
                    || source.automation.iter().any(|lane| {
                        lane.enabled
                            && matches!(
                                lane.target,
                                AutomationTarget::Volume | AutomationTarget::Pan
                            )
                    }))
            {
                return Err("freeze this audio plug-in chain at unity gain and centre pan with fader automation disabled".into());
            }
        } else if purpose != TrackPrint::Consolidate
            && (self.project.tracks.len() >= MAX_TRACKS || self.clip_count() >= MAX_CLIPS)
        {
            return Err("free an arrangement track and clip slot before bouncing".into());
        }
        let selection: Vec<u64> = if purpose == TrackPrint::Consolidate {
            if source.frozen.is_some() {
                return Err("unfreeze the track before consolidating".into());
            }
            if source.kind != TrackKind::Audio {
                return Err("consolidate renders audio clips into one audio clip".into());
            }
            let ids: Vec<u64> = self
                .selected_arrangement_clips()
                .filter(|(track, _)| track.id == id)
                .map(|(_, clip)| clip.id)
                .collect();
            if ids.is_empty() {
                return Err("select the audio clips to consolidate".into());
            }
            ids
        } else {
            Vec::new()
        };
        self.error = None;
        self.capture_live_plugin_states(None);
        if let Some(error) = self.error.take() {
            return Err(error);
        }

        let mut render = make_track_print_project(&self.project, id)?;
        if purpose == TrackPrint::Consolidate {
            let track = render.tracks.iter_mut().find(|track| track.id == id).unwrap();
            track.clips.retain(|clip| selection.contains(&clip.id));
            // The lane only: keep clip gain/fades, drop the channel chain.
            track.effects.clear();
            track.live_inserts.clear();
            track.device_chain = None;
            track.instrument = None;
            track.automation.clear();
            track.frozen = None;
        }
        let name = render
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap()
            .name
            .clone();
        let bounds =
            render
                .tracks
                .iter()
                .flat_map(|track| &track.clips)
                .fold(None, |bounds, clip| {
                    let start = clip.start.ticks();
                    let end = start.saturating_add(clip.duration.ticks());
                    Some(bounds.map_or((start, end), |(first, last): (i64, i64)| {
                        (first.min(start), last.max(end))
                    }))
                });
        let frozen_paths = render
            .tracks
            .iter()
            .filter_map(|track| track.frozen.as_ref())
            .map(|frozen| self.frozen_media_path(frozen))
            .collect();
        let frozen_end = self.frozen_end_frame(frozen_paths)?;
        let (mut first, mut last) = bounds.unwrap_or_default();
        if frozen_end > 0 {
            first = 0;
            let tick = self.tick_at_frame(frozen_end);
            last = last.max(tick + i64::from(self.tick_to_frame(tick) < frozen_end));
        } else if bounds.is_none() {
            return Err("this track has no arrangement clips".into());
        }
        if (purpose == TrackPrint::Bounce || purpose == TrackPrint::Consolidate) && first > 0 {
            let nominal_start = self.tick_to_frame(first);
            let earliest = render.tracks.iter().flat_map(|track| &track.clips).try_fold(
                nominal_start,
                |earliest, clip| match &clip.kind {
                    ClipKind::Audio(audio) => self.arrangement_audio_placement(clip, audio)
                        .map(|placement| earliest.min(placement.start_frame)),
                    ClipKind::Midi(_) => Ok(earliest),
                },
            )?;
            if earliest < nominal_start {
                let tick = self.tick_at_frame(earliest);
                first = tick - i64::from(self.tick_to_frame(tick) > earliest);
            }
        }
        let (start_tick, end_tick) = match purpose {
            TrackPrint::Freeze => (0, last),
            TrackPrint::Bounce | TrackPrint::Consolidate => (first, last),
            TrackPrint::BounceSelection => self
                .arrangement_export_selection()
                .or_else(|| {
                    let bracket = self
                        .project
                        .arrangement_loop
                        .filter(|bracket| bracket.is_valid())?;
                    Some((bracket.start.ticks(), bracket.end.ticks()))
                })
                .ok_or("select arrangement clips or set a loop bracket to bounce a range")?,
        };
        // Clone the project settings, then compile only the requested track
        // or group. Restore the editor's project before propagating errors.
        std::mem::swap(&mut self.project, &mut render);
        let view = std::mem::replace(&mut self.view, View::Arrangement);
        let compiled = self.compiled_plugin_export_graph();
        let schedule = self.arrangement_schedule_with_routes(&self.offline_routes);
        self.view = view;
        std::mem::swap(&mut self.project, &mut render);
        let compiled = compiled?;
        let rate = self.sample_rate;
        let start = self.tick_to_frame(start_tick);
        let content_end = self.tick_to_frame(end_tick);
        let nominal = content_end.saturating_sub(start);
        let tail = if matches!(purpose, TrackPrint::BounceSelection | TrackPrint::Consolidate) {
            0
        } else if render.tracks.iter().any(|track| {
            track.frozen.is_none()
                && (track.kind == TrackKind::Midi
                    || track.effects.iter().any(|effect| effect.enabled))
        }) {
            compiled.tail_frames.max(u64::from(rate) * 10)
        } else {
            compiled.tail_frames
        };
        let frames = nominal.saturating_add(tail);
        if frames == 0 || frames > MAX_WAV_FRAMES {
            discard_plugin_export(compiled);
            return Err("the selected render length is outside the wav limit".into());
        }

        let directory = project_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("media");
        let (wav, file) =
            match open_track_print_wav(&directory, &name, purpose) {
                Ok(output) => output,
                Err(error) => {
                    discard_plugin_export(compiled);
                    return Err(error);
                }
            };
        let (sender, result) = export_mpsc::channel();
        let output = wav.clone();
        std::thread::spawn(move || {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: rate,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            };
            let rendered = hound::WavWriter::new(std::io::BufWriter::new(file), spec)
                .map_err(|e| e.to_string());
            let rendered = match rendered {
                Ok(mut writer) => {
                    let mut scanned = 0;
                    let mut written = 0;
                    let mut first_audible_frame = None;
                    let mut last_audible_end = 0;
                    let result =
                        stream_export(compiled, &schedule, start, frames, true, |samples| {
                            for pair in samples.chunks_exact(2) {
                                let audible = pair[0] != 0.0 || pair[1] != 0.0;
                                if audible {
                                    first_audible_frame.get_or_insert(scanned);
                                    last_audible_end = scanned + 1;
                                }
                                // Preserve every sample of the original range.
                                // After it, carry forward interior silence and
                                // stop the file at the last nonzero frame.
                                if scanned < nominal || audible {
                                    for _ in written..scanned {
                                        writer.write_sample(0.0_f32).map_err(export_error)?;
                                        writer.write_sample(0.0_f32).map_err(export_error)?;
                                    }
                                    writer.write_sample(pair[0]).map_err(export_error)?;
                                    writer.write_sample(pair[1]).map_err(export_error)?;
                                    written = scanned + 1;
                                }
                                scanned += 1;
                            }
                            Ok(())
                        });
                    result.and_then(|_| {
                        writer.finalize().map_err(export_error)?;
                        Ok(TrackPrintSpan {
                            first_audible_frame,
                            last_audible_end,
                            frames: written,
                        })
                    })
                }
                Err(error) => {
                    discard_plugin_export(compiled);
                    Err(error)
                }
            };
            let failed = rendered.is_err();
            if sender.send(rendered).is_err() || failed {
                let _ = fs::remove_file(output);
            }
        });
        self.track_print_job = Some(TrackPrintJob {
            result,
            original: self.project.clone(),
            project_path,
            wav,
            track: id,
            purpose,
            selection,
            start_tick,
            end_tick,
            rate,
        });
        self.status = format!("rendering {name}…");
        Ok(())
    }

    fn poll_track_print(&mut self) {
        let Some(pending) = &self.track_print_job else {
            return;
        };
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(export_mpsc::TryRecvError::Empty) => return,
            Err(export_mpsc::TryRecvError::Disconnected) => {
                Err("track render worker disconnected".into())
            }
        };
        let pending = self.track_print_job.take().unwrap();
        if let Err(error) = result.and_then(|span| self.apply_track_print(&pending, span)) {
            let _ = fs::remove_file(&pending.wav);
            self.status = "track render failed".into();
            self.error = Some(error);
        }
    }

    fn apply_track_print(
        &mut self,
        job: &TrackPrintJob,
        span: TrackPrintSpan,
    ) -> Result<(), String> {
        if self.project_path.as_ref() != Some(&job.project_path)
            || self.sample_rate != job.rate
            || self.project != job.original
            || self.recorder.is_some()
            || self.midi_take.is_some()
        {
            return Err(
                "the project changed while the track was rendering. render it again.".into(),
            );
        }
        let index = self
            .project
            .tracks
            .iter()
            .position(|track| track.id == job.track)
            .ok_or("the source track was removed")?;
        let frozen_path = (job.purpose == TrackPrint::Freeze)
            .then(|| std::path::absolute(&job.wav))
            .transpose()
            .map_err(|error| format!("resolve frozen render path: {error}"))?;
        self.decode_cached(frozen_path.as_deref().unwrap_or(&job.wav))?;
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        let rendered_start = self.tick_to_frame(job.start_tick);
        let (start_tick, end_tick, source_offset_frames) = if job.purpose == TrackPrint::Bounce {
            let first = rendered_start + span.first_audible_frame.unwrap_or(0);
            let start_tick = self.tick_at_frame(first);
            let start_tick = start_tick - i64::from(self.tick_to_frame(start_tick) > first);
            let end = rendered_start
                + if span.first_audible_frame.is_some() {
                    span.last_audible_end
                } else {
                    span.frames
                };
            let end_tick = self.tick_at_frame(end);
            let end_tick = end_tick + i64::from(self.tick_to_frame(end_tick) < end);
            (
                start_tick,
                end_tick,
                self.tick_to_frame(start_tick)
                    .saturating_sub(rendered_start),
            )
        } else {
            (job.start_tick, job.end_tick, 0)
        };
        let descendants = if job.purpose == TrackPrint::Bounce
            && self.project.tracks[index].kind == TrackKind::Group
        {
            group_print_descendants(&self.project, job.track)
        } else {
            HashSet::new()
        };
        let source = &mut self.project.tracks[index];
        if job.purpose == TrackPrint::Freeze {
            source.armed = false;
            source.frozen = Some(daw_core::model::FrozenRender {
                path: frozen_path.expect("prepared for Freeze"),
                frames: span.frames,
            });
            self.status = format!("frozen {}", source.name);
        } else if job.purpose == TrackPrint::Consolidate {
            let clip_id = self.next_id;
            self.next_id = clip_id.checked_add(1).ok_or("no clip ids remain")?;
            source.clips.retain(|clip| !job.selection.contains(&clip.id));
            let clip = printed_clip(clip_id, job.wav.clone(), start_tick, end_tick);
            source.clips.push(clip);
            source.clips.sort_by_key(|clip| clip.start.ticks());
            self.selected_track = Some(job.track);
            self.selected_clip = Some(clip_id);
            self.arrangement_selection = vec![clip_id];
            self.status = "consolidated the selected clips into one audio clip".into();
        } else {
            let id = self.next_id;
            let clip_id = id.checked_add(1).ok_or("no track and clip ids remain")?;
            self.next_id = clip_id
                .checked_add(1)
                .ok_or("no track and clip ids remain")?;
            let mut track = Track::new(id, format!("{} bounce", source.name), TrackKind::Audio);
            track.group_id = source.group_id;
            let mut clip = printed_clip(clip_id, job.wav.clone(), start_tick, end_tick);
            if let ClipKind::Audio(audio) = &mut clip.kind {
                audio.source_offset_frames = source_offset_frames;
            }
            track.clips.push(clip);
            if job.purpose == TrackPrint::Bounce {
                track.volume = source.volume;
                track.pan = source.pan;
                track.sends = source.sends.clone();
                track.solo = source.solo;
                track.automation = source
                    .automation
                    .iter()
                    .filter(|lane| {
                        matches!(
                            lane.target,
                            AutomationTarget::Volume | AutomationTarget::Pan
                        )
                    })
                    .cloned()
                    .collect();
                source.muted = true;
                source.solo = false;
            }
            for child in self.project.tracks.iter_mut()
                .filter(|child| descendants.contains(&child.id))
            {
                track.solo |= std::mem::take(&mut child.solo);
            }
            self.project.tracks.insert(index + 1, track);
            self.selected_track = Some(id);
            self.selected_clip = Some(clip_id);
            self.status = "bounce added to arrangement".into();
        }
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        self.dirty = true;
        self.restart_for_edit();
        Ok(())
    }

    fn change_frozen_track(&mut self, id: u64, flatten: bool) -> Result<(), String> {
        if self.recorder.is_some() || self.midi_take.is_some() {
            return Err("finish recording before changing a frozen track".into());
        }
        let Some(frozen) = self
            .project
            .tracks
            .iter()
            .find(|t| t.id == id)
            .and_then(|track| track.frozen.as_ref())
        else {
            return Ok(());
        };
        if flatten {
            if self
                .project
                .tracks
                .iter()
                .any(|t| t.id == id && !t.session_slots.is_empty())
            {
                return Err(
                    "move this track’s session clips to another track before flattening".into(),
                );
            }
            let path = self.frozen_media_path(frozen);
            self.decode_cached(&path)?;
            let frames = self.media[&path].frames();
            let tick = self.tick_at_frame(frames);
            let end_tick = tick
                .saturating_add(i64::from(self.tick_to_frame(tick) < frames))
                .max(1);
            let clip_id = self.next_id;
            self.next_id = self.next_id.checked_add(1).ok_or("no clip ids remain")?;
            let track = self.project.track_mut(id).unwrap();
            track.kind = TrackKind::Audio;
            track.clips = vec![printed_clip(clip_id, path, 0, end_tick)];
            track.instrument = None;
            track.effects.clear();
            track.live_inserts.clear();
            track.device_chain = None;
            track.automation.retain(|lane| {
                matches!(
                    lane.target,
                    AutomationTarget::Volume | AutomationTarget::Pan
                )
            });
            self.selected_track = Some(id);
            self.selected_clip = Some(clip_id);
        }
        self.project.track_mut(id).unwrap().frozen = None;
        self.dirty = true;
        self.restart_for_edit();
        Ok(())
    }
}

fn printed_clip(id: u64, path: PathBuf, start: i64, end: i64) -> Clip {
    Clip {
        id,
        start: MusicalTime::from_ticks(start),
        duration: MusicalTime::from_ticks(end.saturating_sub(start).max(1)),
        kind: ClipKind::Audio(daw_core::AudioClip::new(path)),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    }
}

#[cfg(test)]
mod track_print_tests {
    use super::*;

    fn wait_for_print(studio: &mut Studio) {
        let until = Instant::now() + Duration::from_secs(8);
        while studio.track_print_job.is_some() {
            assert!(Instant::now() < until, "track render timed out");
            studio.poll_track_print();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
    }

    fn capture(studio: &mut Studio) -> Vec<f32> {
        let compiled = studio.compiled_plugin_export_graph().unwrap();
        let schedule = studio.compiled_arrangement_schedule();
        let mut pcm = Vec::new();
        stream_export(compiled, &schedule, 0, 24_000, false, |chunk| {
            pcm.extend_from_slice(chunk);
            Ok(())
        })
        .unwrap();
        pcm
    }

    #[test]
    fn frozen_audio_keeps_mixer_automation_and_only_taps_to_active_monitors() {
        let directory = std::env::temp_dir().join(format!("rusty-frozen-tap-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let wav = directory.join("render.wav");
        write_export_wav(
            &wav, 48_000, None, DitherMode::Truncation,
            std::iter::once(Ok(vec![0.25; 4096])),
        ).unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Frozen mixer", Tempo::default());
        let source = Track::new(1, "Input", TrackKind::Audio);
        let mut frozen = Track::new(2, "Frozen", TrackKind::Audio);
        let mut listener = Track::new(3, "Listener", TrackKind::Audio);
        let tap = |track_id| Some(AudioInputTap::Track { track_id, stage: TrackTapStage::PostFx });
        frozen.input_tap = tap(source.id);
        listener.input_tap = tap(frozen.id);
        frozen.frozen = Some(daw_core::FrozenRender { path: wav, frames: 2048 });
        frozen.live_inserts.push(daw_core::ClapLiveInsert {
            uid: 4, bundle: "unused.clap".into(), class_id: "unused".into(), enabled: true,
            state: None, last_touched: None,
                    sidechain: None,
});
        for (target, value) in [(AutomationTarget::Volume, 0.5), (AutomationTarget::Pan, -1.0)] {
            let mut lane = AutomationLane::new(target);
            lane.set_point(MusicalTime::ZERO, value);
            frozen.automation.push(lane);
        }
        let audio_node = Studio::track_audio_node(frozen.id).unwrap();
        let insert_bus = Studio::live_audio_bus_node(frozen.id).unwrap();
        let monitor = Studio::monitor_node(frozen.id).unwrap();
        assert_eq!(Studio::track_mix_nodes(&frozen, false), [audio_node]);
        assert_eq!(Studio::track_mix_nodes(&frozen, true), [insert_bus]);
        studio.project.tracks = vec![source, frozen, listener];

        let graph = studio.compiled_graph_with_live(true).unwrap();
        assert!(graph.node_ids().any(|id| id == audio_node));
        assert!(graph.node_ids().all(|id| id != monitor && id != insert_bus));
        let listener_tap = Studio::tap_input_node(3).unwrap();
        assert!(graph.delay_for_route(audio_node, listener_tap).is_some());
        drop(graph);

        let curves = studio.compiled_automation_curves();
        assert_eq!(curves.len(), 2);
        assert!(curves.iter().all(|curve| curve.node == audio_node));
        let pcm = capture(&mut studio);
        assert_eq!(&pcm[..2], &[0.125, 0.0]);

        studio.view = View::Session;
        let graph = studio.compiled_graph_with_live(false).unwrap();
        assert!(graph.node_ids().any(|id| id == monitor));
        assert!(graph.node_ids().any(|id| id == insert_bus));
        studio.view = View::Arrangement;
        studio.change_frozen_track(2, false).unwrap();
        assert_eq!(studio.project.tracks[1].input_tap, tap(1));
        let graph = studio.compiled_graph_with_live(false).unwrap();
        assert!(graph.node_ids().any(|id| id == monitor));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn group_bounce_keeps_nested_audio_and_transfers_nested_solo() {
        let directory = std::env::temp_dir().join(format!("rusty-nested-bounce-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let wav = directory.join("nested.wav");
        write_export_wav(
            &wav, 48_000, None, DitherMode::Truncation,
            std::iter::once(Ok(vec![0.25; 4096])),
        ).unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Nested bounce", Tempo::default());
        studio.project_path = Some(directory.join("Song.rusty"));
        studio.next_id = 100;
        let group = Track::new(1, "Outer", TrackKind::Group);
        let mut subgroup = Track::new(2, "Inner", TrackKind::Group);
        subgroup.group_id = Some(1);
        subgroup.volume = 0.5;
        let mut nested = Track::new(3, "Nested source", TrackKind::Audio);
        nested.group_id = Some(2);
        nested.solo = true;
        nested.clips.push(printed_clip(4, wav, 0, PPQ));
        let unrelated = Track::new(5, "Unrelated", TrackKind::Audio);
        studio.project.tracks = vec![group, subgroup, nested, unrelated];

        let reference = capture(&mut studio);
        assert_eq!(&reference[..2], &[0.125, 0.125]);
        studio.print_track(1, TrackPrint::Bounce).unwrap();
        wait_for_print(&mut studio);
        assert!(!studio.project.tracks.iter().find(|track| track.id == 3).unwrap().solo);
        assert!(studio.project.tracks.iter().find(|track| track.id == 100).unwrap().solo);
        assert_eq!(capture(&mut studio), reference);
        studio.history_step(false);
        assert!(studio.project.tracks.iter().find(|track| track.id == 3).unwrap().solo);
        assert_eq!(capture(&mut studio), reference);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn consolidate_rejects_a_frozen_track_before_any_mutation() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project_path = Some(std::env::temp_dir().join("song.rusty"));
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: "frozen.wav".into(),
            frames: 1,
        });
        studio.arrangement_selection = vec![2];
        studio.selected_clip = Some(2);
        let before = studio.project.clone();
        let error = studio.print_track(1, TrackPrint::Consolidate).unwrap_err();
        assert!(error.contains("unfreeze"), "{error}");
        assert_eq!(studio.project, before);
    }

    #[test]
    fn audio_consolidate_replaces_the_selection_with_one_exact_length_clip() {
        let directory = std::env::temp_dir().join(format!(
            "rusty-consolidate-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let wav = directory.join("tone.wav");
        write_export_wav(
            &wav, 48_000, None, DitherMode::Truncation,
            std::iter::once(Ok(vec![0.25; 96_000])),
        ).unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Consolidate", Tempo::default());
        studio.project_path = Some(directory.join("Song.rusty"));
        studio.next_id = 100;
        studio.decode_cached(&wav).unwrap();
        let mut track = Track::new(1, "Guitar", TrackKind::Audio);
        let mut first = printed_clip(4, wav.clone(), 0, PPQ);
        let mut second = printed_clip(5, wav.clone(), 2 * PPQ, 3 * PPQ);
        if let (ClipKind::Audio(a), ClipKind::Audio(b)) = (&mut first.kind, &mut second.kind) {
            a.source_offset_frames = 0;
            b.source_offset_frames = 0;
        }
        track.clips = vec![first, second];
        track.effects.push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        studio.project.tracks = vec![track];
        studio.arrangement_selection = vec![4, 5];
        studio.selected_clip = Some(5);

        studio.print_track(1, TrackPrint::Consolidate).unwrap();
        wait_for_print(&mut studio);
        let track = &studio.project.tracks[0];
        assert_eq!(track.clips.len(), 1);
        assert_eq!(track.clips[0].start.ticks(), 0);
        assert_eq!(track.clips[0].duration.ticks(), 3 * PPQ,
            "the consolidated clip spans the exact selected range");
        assert_eq!(track.effects.len(), 1, "the original channel chain stays editable");
        assert_eq!(studio.arrangement_selection, vec![track.clips[0].id]);
        assert!(wav.exists(), "the source media is unchanged");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn frozen_media_reopens_after_a_relative_save_project_move_and_save_as() {
        let directory = PathBuf::from("target").join(format!("rusty-freeze-path-{}", std::process::id()));
        let original = directory.join("original");
        let moved = directory.join("moved");
        fs::create_dir_all(&original).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project_path = Some(original.join("Song.rusty"));
        let track = studio.project.tracks[0].id;
        assert_eq!(studio.project.tracks[0].kind, TrackKind::Midi);
        studio.print_track(track, TrackPrint::Freeze).unwrap();
        wait_for_print(&mut studio);
        let frozen_pcm = capture(&mut studio);
        assert!(frozen_pcm.iter().any(|sample| sample.abs() > 0.01));
        studio.save_project(false);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let saved = load_project_bytes(&fs::read(original.join("Song.rusty")).unwrap()).unwrap();
        let render = saved.project.tracks[0].frozen.as_ref().unwrap();
        assert!(render.path.starts_with("media"));

        fs::rename(&original, &moved).unwrap();
        studio.load_project_path(moved.join("Song.rusty"));
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(capture(&mut studio), frozen_pcm);

        let destination = directory.join("Copy.rusty");
        studio.start_save(destination.clone());
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(capture(&mut studio), frozen_pcm);
        studio.load_project_path(destination);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(capture(&mut studio), frozen_pcm);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn brief201_legacy_frozen_path_opens_and_prepares_media_at_open_and_boot() {
        let directory = PathBuf::from("target").join(format!(
            "rusty-legacy-freeze-path-{}", std::process::id()
        ));
        let media = directory.join("media");
        fs::create_dir_all(&media).unwrap();
        let wav = media.join("frozen.wav");
        write_export_wav(
            &wav, 48_000, None, DitherMode::Truncation,
            std::iter::once(Ok(vec![0.25; 4096])),
        ).unwrap();
        let wav_absolute = std::path::absolute(&wav).unwrap();
        let project_path = directory.join("Song.rusty");
        let mut project = Project::new("Legacy freeze", Tempo::default());
        let mut frozen_track = Track::new(1, "Frozen", TrackKind::Audio);
        frozen_track.frozen = Some(daw_core::FrozenRender {
            path: wav.clone(),
            frames: 2048,
        });
        project.tracks.push(frozen_track);
        fs::write(&project_path, serde_json::to_vec(&project).unwrap()).unwrap();

        // The early writer saved a path prefixed with the project's relative folder.
        // Boot receives a relative argument and File Open may receive an absolute one.
        let boot = load_project_for_boot(project_path.clone(), 48_000, true, &BootCounter::default())
            .unwrap();
        assert!(boot.missing.is_empty(), "{:?}", boot.missing);
        assert!(boot.media.contains_key(&wav_absolute));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_project_path(std::path::absolute(&project_path).unwrap());
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.media.contains_key(&wav_absolute));
        assert_eq!(&capture(&mut studio)[..2], &[0.25, 0.25]);

        // Current portable form is preferred and missing frozen media is reported at Open.
        let frozen = project.tracks[0].frozen.as_mut().unwrap();
        frozen.path = PathBuf::from("media").join("frozen.wav");
        fs::write(&project_path, serde_json::to_vec(&project).unwrap()).unwrap();
        studio.load_project_path(project_path.clone());
        assert!(studio.media.contains_key(&wav_absolute));
        fs::remove_file(wav).unwrap();
        studio.load_project_path(project_path.clone());
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("frozen.wav")));
        let boot = load_project_for_boot(project_path, 48_000, true, &BootCounter::default())
            .unwrap();
        assert_eq!(boot.missing.len(), 1);
        assert!(
            boot.missing[0]
                .path
                .to_string_lossy()
                .contains("frozen.wav")
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn brief201_legacy_frozen_fallback_stays_inside_project_and_prefers_portable_path() {
        let directory = std::env::temp_dir().join(format!(
            "rusty-freeze-fallback-{}", std::process::id()
        ));
        let project = directory.join("project");
        fs::create_dir_all(project.join("media")).unwrap();
        let outside = directory.join("outside.wav");
        fs::write(&outside, []).unwrap();
        let legacy = project.join("media").join("old.wav");
        std::os::unix::fs::symlink(&outside, &legacy).unwrap();
        let saved = Path::new("project/media/old.wav");
        let primary = project.join(saved);

        assert_eq!(Studio::resolve_relative_frozen_path(&project, saved), primary);
        fs::remove_file(&legacy).unwrap();
        fs::write(&legacy, []).unwrap();
        assert_eq!(Studio::resolve_relative_frozen_path(&project, saved), legacy);

        fs::create_dir_all(primary.parent().unwrap()).unwrap();
        fs::write(&primary, []).unwrap();
        assert_eq!(Studio::resolve_relative_frozen_path(&project, saved), primary);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn brief201_whole_track_and_group_bounce_keep_calibrated_leading_frames() {
        let directory = std::env::temp_dir().join(format!(
            "rusty-calibrated-bounce-{}", std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        let wav = directory.join("source.wav");
        let mut source = vec![0.0; 4096];
        source[..32].fill(0.25);
        write_export_wav(
            &wav, 48_000, None, DitherMode::Truncation,
            std::iter::once(Ok(source)),
        ).unwrap();

        for grouped in [false, true] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            studio.project = Project::new("Calibrated bounce", Tempo::default());
            studio.project_path = Some(directory.join("Song.rusty"));
            studio.next_id = 100;
            let mut track = Track::new(2, "Source", TrackKind::Audio);
            let mut clip = printed_clip(3, wav.clone(), PPQ / 4, PPQ / 2);
            let ClipKind::Audio(audio) = &mut clip.kind else { unreachable!() };
            audio.placement_offset_ns = -1_000_000;
            track.clips.push(clip);
            if grouped {
                track.group_id = Some(1);
                studio.project.tracks.push(Track::new(1, "Parent", TrackKind::Group));
            }
            studio.project.tracks.push(track);

            let reference = capture(&mut studio);
            let first = 2 * (6000 - 48);
            assert_eq!(&reference[first..first + 2], &[0.25, 0.25]);
            let target = if grouped { 1 } else { 2 };
            studio.print_track(target, TrackPrint::Bounce).unwrap();
            wait_for_print(&mut studio);
            assert!(capture(&mut studio) == reference, "bounce moved or lost audio");

            // Explicit ranges must keep their authored bounds, even if a clip began early.
            studio.arrangement_selection.clear();
            studio.selected_clip = Some(3);
            studio.print_track(target, TrackPrint::BounceSelection).unwrap();
            let pending = studio.track_print_job.as_ref().unwrap();
            assert_eq!((pending.start_tick, pending.end_tick), (PPQ / 4, PPQ / 2));
            wait_for_print(&mut studio);

            studio.arrangement_selection.clear();
            studio.selected_clip = None;
            studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
                start: MusicalTime::from_ticks(PPQ / 4),
                end: MusicalTime::from_ticks(PPQ / 2),
                enabled: true,
            });
            studio.print_track(target, TrackPrint::BounceSelection).unwrap();
            let pending = studio.track_print_job.as_ref().unwrap();
            assert_eq!((pending.start_tick, pending.end_tick), (PPQ / 4, PPQ / 2));
            wait_for_print(&mut studio);
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    #[ignore = "requires /usr/lib/clap/lsp-plugins.clap and RUSTY_PLUGIN_WORKER"]
    fn frozen_lsp_track_replays_the_same_samples_without_an_insert_worker() {
        let directory =
            std::env::temp_dir().join(format!("rusty-frozen-lsp-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.wav");
        write_export_wav(
            &source,
            48_000,
            None,
            DitherMode::Truncation,
            std::iter::once(Ok(vec![0.25; 4096])),
        )
        .unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Track freeze", Tempo::default());
        studio.project_path = Some(directory.join("Song.rusty"));
        let mut track = Track::new(1, "Limiter", TrackKind::Audio);
        track.clips.push(printed_clip(2, source, 0, PPQ));
        track.live_inserts.push(daw_core::ClapLiveInsert {
            uid: 3,
            bundle: PathBuf::from("/usr/lib/clap/lsp-plugins.clap"),
            class_id: "in.lsp-plug.limiter_stereo".into(),
            enabled: true,
            state: None,
            last_touched: None,
                    sidechain: None,
});
        studio.project.tracks.push(track);
        let reference = capture(&mut studio);
        assert!(reference.iter().any(|sample| sample.abs() > 0.01));
        studio.print_track(1, TrackPrint::Freeze).unwrap();
        wait_for_print(&mut studio);
        let frozen = studio.compiled_graph_with_live(true).unwrap();
        assert!(!studio.live_plugin_runtimes.contains_key(&1));
        drop(frozen);
        assert_eq!(capture(&mut studio), reference);
        studio.change_frozen_track(1, false).unwrap();
        assert_eq!(capture(&mut studio), reference);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn freeze_bounce_and_flatten_reuse_the_rendered_arrangement_samples() {
        let directory = std::env::temp_dir().join(format!("rusty-print-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Track print", Tempo::default());
        studio.project_path = Some(directory.join("Song.rusty"));
        studio.next_id = 100;
        let hit = directory.join("pulse.wav");
        write_export_wav(
            &hit,
            48_000,
            None,
            DitherMode::Truncation,
            std::iter::once(Ok(vec![0.25; 4096])),
        )
        .unwrap();
        let mut rack = daw_core::DrumRackState::default();
        rack.pads[0].sample = Some(daw_core::SampleRef::File { path: hit });
        let mut track = Track::new(1, "Drums", TrackKind::Midi);
        track.instrument = Some(BuiltinInstrument::drum_rack(rack));
        track.volume = 0.6;
        track.pan = -0.3;
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(daw_core::MidiClip::new(vec![MidiNote { expression: None,
                step: Default::default(),
                pitch: 36,
                velocity: 100,
                muted: false,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(track);
        studio.project.tracks[0].solo = true;
        let original = capture(&mut studio);
        assert!(original.iter().any(|sample| sample.abs() > 0.01));
        studio.print_track(1, TrackPrint::Bounce).unwrap();
        wait_for_print(&mut studio);
        assert!(studio.project.tracks[0].muted);
        assert_eq!(studio.project.tracks[1].kind, TrackKind::Audio);
        assert_eq!(capture(&mut studio), original);
        studio.history_step(false);
        assert_eq!(studio.project.tracks.len(), 1);
        assert!(!studio.project.tracks[0].muted);
        studio.history_step(true);
        assert_eq!(capture(&mut studio), original);
        studio.history_step(false);
        studio.print_track(1, TrackPrint::Freeze).unwrap();
        wait_for_print(&mut studio);
        assert!(studio.project.tracks[0].frozen.is_some());
        assert_eq!(capture(&mut studio), original);
        studio.change_frozen_track(1, false).unwrap();
        assert_eq!(capture(&mut studio), original);
        studio.print_track(1, TrackPrint::Freeze).unwrap();
        wait_for_print(&mut studio);
        studio.change_frozen_track(1, true).unwrap();
        assert!(studio.project.tracks[0].frozen.is_none());
        assert_eq!(studio.project.tracks[0].kind, TrackKind::Audio);
        assert_eq!(capture(&mut studio), original);
        fs::remove_dir_all(directory).unwrap();
    }
}
