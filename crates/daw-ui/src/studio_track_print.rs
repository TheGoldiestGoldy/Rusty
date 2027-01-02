// SPDX-License-Identifier: GPL-3.0-or-later
// Arrangement track renders use the existing offline sequencer and isolated
// plug-in workers. The project is edited only after the WAV is complete.

use super::studio_export_sound::PrintSounds;
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrackPrint {
    Bounce,
    BounceSelection,
    Freeze,
    /// Render the selected clips' lane (no track effects) into one clip.
    Consolidate,
}

pub(super) struct TrackPrintJob {
    pub(super) result: export_mpsc::Receiver<Result<TrackPrintSpan, String>>,
    pub(super) original: Project,
    pub(super) project_path: PathBuf,
    pub(super) wav: PathBuf,
    pub(super) track: u64,
    pub(super) purpose: TrackPrint,
    /// Source clips replaced when `purpose` is Consolidate.
    pub(super) selection: Vec<u64>,
    pub(super) start_tick: i64,
    pub(super) end_tick: i64,
    pub(super) rate: u32,
}

pub(super) struct TrackPrintSpan {
    first_audible_frame: Option<u64>,
    last_audible_end: u64,
    pub(super) frames: u64,
}

/// These rows mean one channel. Among `several` highlighted ones they say which.
pub(super) fn track_print_menu(
    ui: &mut egui::Ui,
    track: &Track,
    several: usize,
    action: &mut Option<TrackAction>,
) {
    let of = |verb: &str| {
        if several > 1 {
            format!("{verb} of {}", menu_name(&track.name))
        } else {
            verb.to_owned()
        }
    };
    if !matches!(
        track.kind,
        TrackKind::Audio | TrackKind::Midi | TrackKind::Group
    ) {
        return;
    }
    if !track.take_lanes.is_empty() {
        if ui
            .add(EgMenuItem::new(of(if track.take_lanes_collapsed {
                "show take lanes"
            } else {
                "hide take lanes"
            })))
            .help(
                "TAKE LANES",
                "show or hide the loop-recorded takes under this track.",
            )
            .clicked()
        {
            *action = Some(TrackAction::ToggleTakeLanes(track.id));
            ui.close();
        }
        if track.clips.iter().any(|clip| clip.take_id.is_some())
            && ui.add(EgMenuItem::new(of("flatten comp")))
                .help("FLATTEN COMP", "render the comp into one new audio clip. the takes and their files stay; undo restores the comp.")
                .clicked()
        {
            *action = Some(TrackAction::FlattenComp(track.id));
            ui.close();
        }
    }
    let render = if several > 1 {
        format!("render {}", menu_name(&track.name))
    } else {
        "render channel".to_owned()
    };
    eg_submenu(ui, EgMenuItem::new(render), |ui| {
        if ui
            .add(EgMenuItem::new("bounce to new audio track"))
            .help(
                "BOUNCE",
                "render the device chain before the fader and mute the original track.",
            )
            .clicked()
        {
            *action = Some(TrackAction::Print(track.id, TrackPrint::Bounce));
            ui.close();
        }
        if ui
            .add(EgMenuItem::new("bounce selection to new track"))
            .help(
                "BOUNCE SELECTION",
                "render the selected clips’ time range, or use the arrangement loop bracket.",
            )
            .clicked()
        {
            *action = Some(TrackAction::Print(track.id, TrackPrint::BounceSelection));
            ui.close();
        }
        if track.frozen.is_some() {
            if ui.add(EgMenuItem::new("unfreeze"))
                .help("UNFREEZE", "restore the arrangement track's devices and original clips.")
                .clicked()
            {
                *action = Some(TrackAction::Unfreeze(track.id));
                ui.close();
            }
            if ui.add(EgMenuItem::new("flatten to audio"))
                .help("FLATTEN", "replace the arrangement clips and devices with the frozen audio. undo restores them.")
                .clicked()
            {
                *action = Some(TrackAction::Flatten(track.id));
                ui.close();
            }
        } else if track.kind != TrackKind::Group && ui.add(EgMenuItem::new("freeze"))
            .help("FREEZE", "use a rendered file for arrangement playback while keeping the original clips and devices for unfreeze.")
            .clicked()
        {
            *action = Some(TrackAction::Print(track.id, TrackPrint::Freeze));
            ui.close();
        }
    });
}

fn group_print_descendants(project: &Project, id: u64) -> HashSet<u64> {
    project
        .tracks
        .iter()
        .filter(|track| project.group_ancestors(track).any(|group| group.id == id))
        .map(|track| track.id)
        .collect()
}

pub(super) fn make_track_print_project(project: &Project, id: u64) -> Result<Project, String> {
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
                && project.tracks.iter().any(|bus| {
                    bus.id == destination
                        && matches!(bus.kind, TrackKind::Group | TrackKind::Return)
                })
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
    pub(super) fn frozen_media_path(&self, frozen: &daw_core::model::FrozenRender) -> PathBuf {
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

    pub(super) fn frozen_end_frame(&mut self, paths: Vec<PathBuf>) -> Result<u64, String> {
        let mut end = 0;
        for path in paths {
            self.decode_cached(&path)?;
            end = end.max(self.media[&path].frames());
        }
        Ok(end)
    }

    pub(super) fn print_track(&mut self, id: u64, purpose: TrackPrint) -> Result<(), String> {
        if self.track_print_job.is_some()
            || self.export_job.is_some()
            || self.audio_take_present()
            || self.midi_take_present()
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
        let mut render = make_track_print_project(&self.project, id)?;
        if purpose == TrackPrint::Consolidate {
            let track = render
                .tracks
                .iter_mut()
                .find(|track| track.id == id)
                .unwrap();
            track.clips.retain(|clip| selection.contains(&clip.id));
            // The lane only: keep clip gain/fades, drop the channel chain.
            track.effects.clear();
            track.live_inserts.clear();
            track.device_chain = None;
            track.instrument = None;
            track.automation.clear();
            track.frozen = None;
        } else {
            let heard = sounding_channels(&render, None);
            let job = if purpose == TrackPrint::Freeze {
                "freeze"
            } else {
                "bounce"
            };
            self.take_plugin_sounds(&mut render, &heard, job)?;
        }
        if purpose == TrackPrint::Freeze {
            self.keep_sounds_for_unfreeze(id)?;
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
            let earliest = render
                .tracks
                .iter()
                .flat_map(|track| &track.clips)
                .try_fold(nominal_start, |earliest, clip| match &clip.kind {
                    ClipKind::Audio(audio) => self
                        .arrangement_audio_placement(clip, audio)
                        .map(|placement| earliest.min(placement.start_frame)),
                    ClipKind::Midi(_) => Ok(earliest),
                })?;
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
        let schedule = self.export_schedule_ending_at(self.tick_to_frame(end_tick));
        self.view = view;
        std::mem::swap(&mut self.project, &mut render);
        let compiled = compiled?;
        let rate = self.sample_rate;
        let start = self.tick_to_frame(start_tick);
        let content_end = self.tick_to_frame(end_tick);
        let nominal = content_end.saturating_sub(start);
        let tail = if matches!(
            purpose,
            TrackPrint::BounceSelection | TrackPrint::Consolidate
        ) {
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
        let (wav, file) = match open_track_print_wav(&directory, &name, purpose) {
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
        // What a plug-in has told since the last frame is older than the render.
        self.poll_native_plugin_edits();
        self.plugin_starts.printing = Some(PrintSounds::new(&render));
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

    pub(super) fn poll_track_print(&mut self) {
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
        let mut pending = self.track_print_job.take().unwrap();
        // What Play or a save stored of the plug-ins meanwhile is no edit.
        if let Some(sounds) = self.plugin_starts.printing.take() {
            sounds.follow(&mut pending.original);
        }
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
            || self.audio_take_present()
            || self.midi_take_present()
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
            source
                .clips
                .retain(|clip| !job.selection.contains(&clip.id));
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
            for child in self
                .project
                .tracks
                .iter_mut()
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

    pub(super) fn change_frozen_track(&mut self, id: u64, flatten: bool) -> Result<(), String> {
        if self.audio_take_present() || self.midi_take_present() {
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

pub(super) fn printed_clip(id: u64, path: PathBuf, start: i64, end: i64) -> Clip {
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
#[path = "studio_track_print_tests.rs"]
mod track_print_tests;
