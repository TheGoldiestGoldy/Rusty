// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

/// Longest ending a whole-song export adds. A device that declares a longer
/// tail raises it for that export.
const ENDING_LIMIT_SECONDS: u64 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportRange {
    Song,
    Loop,
    Selection,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportContent {
    Mix,
    Stems,
    Selected,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportNormalize {
    Off,
    Peak,
    Loudness,
}

#[derive(Clone)]
pub(super) struct ExportOptions {
    pub(super) content: ExportContent,
    pub(super) range: ExportRange,
    pub(super) format: ExportFormat,
    pub(super) tracks: HashSet<u64>,
    pub(super) with_master: bool,
    pub(super) rate: Option<u32>,
    pub(super) dither: DitherMode,
    pub(super) normalize: ExportNormalize,
    pub(super) target_lufs: f64,
    pub(super) mp3_bitrate: u16,
    pub(super) until_silence: bool,
    /// Explicit acknowledgement that normalization after an active master
    /// chain can exceed a mastered ceiling. Session-only; never saved.
    pub(super) confirm_master_normalize: bool,
    /// The song's limit in seconds, as the box shows it, and the state of the
    /// project it was worked out for.
    pub(super) ending_limit: Option<((u64, u64, u32), u64)>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            content: ExportContent::Mix,
            range: ExportRange::Song,
            format: ExportFormat::WavFloat,
            tracks: HashSet::new(),
            with_master: false,
            rate: None,
            dither: DitherMode::Truncation,
            normalize: ExportNormalize::Off,
            target_lufs: -14.0,
            mp3_bitrate: 320,
            until_silence: true,
            confirm_master_normalize: false,
            ending_limit: None,
        }
    }
}

pub(super) struct ExportOutput {
    pub(super) channel: Option<u64>,
    pub(super) name: String,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ExportMeasurement {
    pub(super) peak: f32,
    pub(super) lufs: Option<f64>,
    /// The ending was still sounding when it reached its limit.
    pub(super) ending_cut: bool,
}

pub(super) enum ExportStep {
    /// Frames up to the end of the sound, and whether the limit cut it off.
    Rendered(u64, bool),
    Encoded(ExportMeasurement),
}

pub(super) struct ArrangementExportJob {
    pub(super) options: ExportOptions,
    pub(super) project: Project,
    pub(super) rate: u32,
    pub(super) project_path: Option<PathBuf>,
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) outputs: Vec<ExportOutput>,
    pub(super) rendered: Vec<(u64, bool)>,
    pub(super) completed: Vec<ExportMeasurement>,
    pub(super) stage: PathBuf,
    pub(super) destination: PathBuf,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) progress: Arc<AtomicU64>,
    pub(super) result: Option<export_mpsc::Receiver<Result<ExportStep, String>>>,
    /// Free space of a folder, if it says. Tests put a small disk here.
    pub(super) free: fn(&Path) -> Option<u64>,
}

impl Drop for ArrangementExportJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let _ = fs::remove_dir_all(&self.stage);
    }
}

pub(super) fn export_media_name(name: &str, max_bytes: usize) -> String {
    let mut safe = String::new();
    for character in name.chars() {
        let character = if character.is_control() || matches!(character, '/' | '\\' | ':') {
            '_'
        } else {
            character
        };
        if safe.len() + character.len_utf8() > max_bytes {
            break;
        }
        safe.push(character);
    }
    let safe = safe.trim_matches([' ', '.']);
    if safe.is_empty() {
        "untitled".into()
    } else {
        safe.to_owned()
    }
}

impl Studio {
    pub(super) fn open_arrangement_export(&mut self) {
        if self.export_job.is_some()
            || self.track_print_job.is_some()
            || self.audio_take_present()
            || self.midi_take_present()
        {
            self.error = Some("finish recording or the current render first".into());
            return;
        }
        self.export_summary = None;
        let direct = self
            .project
            .tracks
            .iter()
            .filter(|track| track.group_id.is_none());
        self.export_dialog = Some(ExportOptions {
            tracks: direct.map(|track| track.id).collect(),
            until_silence: self.settings.export_ending,
            ..ExportOptions::default()
        });
    }

    /// Whether an export includes the active master channel's devices/fader.
    fn export_includes_master(&self, options: &ExportOptions) -> bool {
        if options.format == ExportFormat::Midi {
            return false;
        }
        match options.content {
            ExportContent::Mix => true,
            ExportContent::Stems | ExportContent::Selected => options.with_master,
        }
    }

    /// Surface normalization that would change gain after an active master
    /// chain and may exceed a limiter ceiling. Selection, not a new default:
    /// the dialog always opens with normalization off.
    fn export_master_normalize_conflict(&self, options: &ExportOptions) -> Option<String> {
        if options.normalize == ExportNormalize::Off || !self.export_includes_master(options) {
            return None;
        }
        // Match the first enabled, nonempty MasterVolume lane used by the
        // arrangement compiler; later lanes do not drive the export.
        let automated_gain = self
            .project
            .master
            .automation
            .iter()
            .find(|lane| {
                lane.enabled
                    && lane.target == AutomationTarget::MasterVolume
                    && !lane.points.is_empty()
            })
            .is_some_and(|lane| {
                lane.points
                    .iter()
                    .any(|point| (point.value - 1.0).abs() > 1.0e-4)
            });
        let active = self
            .project
            .master
            .effects
            .iter()
            .any(|effect| effect.enabled)
            || (self.project.master.volume - 1.0).abs() > 1.0e-4
            || automated_gain;
        if !active {
            return None;
        }
        Some(
            "the master chain is active and already sets the final level. normalization applies extra gain after the chain (and after its limiter), so the finished file can exceed the ceiling you chose. keep normalization off, or confirm extra gain below."
                .into(),
        )
    }

    fn export_normalization_selection(&mut self, options: &mut ExportOptions) {
        // Changing the mode always requires a fresh acknowledgement.
        options.confirm_master_normalize = false;
    }

    fn confirm_extra_master_normalization(&self, options: &ExportOptions) -> Result<(), String> {
        if self.export_master_normalize_conflict(options).is_some()
            && !options.confirm_master_normalize
        {
            return Err(
                "the master chain is active: keep normalization off, or confirm extra normalization after the master chain."
                    .into(),
            );
        }
        Ok(())
    }

    pub(super) fn arrangement_export_window(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.export_job {
            eg_window("exporting")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    let position = job.rendered.len() + job.completed.len();
                    let steps = job.outputs.len() * if job.options.until_silence { 2 } else { 1 };
                    let progress = job.progress.load(Ordering::Relaxed) as f32 / 1000.0;
                    ui.add(
                        egui::ProgressBar::new((position as f32 + progress) / steps as f32)
                            .text(format!("{} / {}", position + 1, steps)),
                    );
                    if ui
                        .button("cancel")
                        .help(
                            "CANCEL EXPORT",
                            "stop rendering and discard the staged files.",
                        )
                        .clicked()
                    {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                });
        }
        if let Some(summary) = &self.export_summary {
            let mut open = true;
            eg_window("export complete")
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label("measured from the exported files");
                    egui::ScrollArea::vertical()
                        .max_height(280.0)
                        .show(ui, |ui| {
                            egui::Grid::new("export-measurements")
                                .striped(true)
                                .show(ui, |ui| {
                                    ui.strong("file");
                                    ui.strong("true peak");
                                    ui.strong("loudness");
                                    ui.end_row();
                                    for (name, measure) in summary {
                                        ui.label(name);
                                        let dbtp = if measure.peak > 0.0 {
                                            format!("{:.1} dBTP", 20.0 * measure.peak.log10())
                                        } else {
                                            "−∞ dBTP".into()
                                        };
                                        ui.label(dbtp);
                                        ui.label(measure.lufs.map_or_else(
                                            || "—".into(),
                                            |lufs| format!("{lufs:.1} LUFS"),
                                        ));
                                        ui.end_row();
                                    }
                                });
                        });
                    if let Some(warning) = cut_ending_warning(summary) {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(warning).color(EG_EMBER_HI).size(12.0),
                            )
                            .wrap(),
                        );
                    }
                });
            if !open {
                self.export_summary = None;
            }
        }
        let Some(mut options) = self.export_dialog.take() else {
            return;
        };
        let state = (
            self.project_generation,
            self.history.revision(),
            self.sample_rate,
        );
        let limit = match options.ending_limit {
            Some((known, limit)) if known == state => limit,
            _ => {
                let limit = self
                    .song_tail_frames()
                    .div_ceil(u64::from(self.sample_rate))
                    .max(ENDING_LIMIT_SECONDS);
                options.ending_limit = Some((state, limit));
                limit
            }
        };
        let mut open = true;
        let mut export = false;
        eg_window("export arrangement").open(&mut open).collapsible(false).show(ctx, |ui| {
            egui::ComboBox::from_id_salt("export-format").selected_text(options.format.label()).show_ui(ui, |ui| { eg_menu_body(ui);
                for format in ExportFormat::ALL {
                    if ui.selectable_value(&mut options.format, format, format.label()).changed() {
                        options.dither = if format.bits() == Some(16) { DitherMode::Tpdf } else { DitherMode::Truncation };
                        if format == ExportFormat::Midi && options.content == ExportContent::Stems {
                            options.content = ExportContent::Mix;
                        }
                    }
                }
            }).response.help("EXPORT FORMAT", "choose pcm, lossless compressed audio, mp3 or standard midi.");
            ui.horizontal(|ui| {
                eg_tab(ui, &mut options.content, ExportContent::Mix, if options.format == ExportFormat::Midi { "all midi tracks" } else { "mixdown" }).help("MIXDOWN", "export one file from the master output.");
                if options.format != ExportFormat::Midi {
                    eg_tab(ui, &mut options.content, ExportContent::Stems, "stems").help("STEMS", "export one file per checked channel.");
                }
                eg_tab(ui, &mut options.content, ExportContent::Selected, if options.format == ExportFormat::Midi { "selected clip" } else { "selected tracks" }).help("SELECTION", "use the current arrangement selection.");
            });
            if options.format != ExportFormat::Midi {
                ui.horizontal(|ui| {
                    eg_tab(ui, &mut options.range, ExportRange::Song, "whole song").help("WHOLE SONG", "start at the beginning and render all arrangement clips.");
                    eg_tab(ui, &mut options.range, ExportRange::Loop, "loop bracket").help("LOOP BRACKET", "render between the arrangement loop markers.");
                    eg_tab(ui, &mut options.range, ExportRange::Selection, "selected clip range").help("SELECTED CLIP RANGE", "render from the earliest selected clip start to the latest selected clip end.");
                });
                if options.content != ExportContent::Mix {
                    ui.checkbox(&mut options.with_master, "include master chain").help("MASTER CHAIN",
                        "process each file separately through the master fader and effects.");
                }
                if options.content == ExportContent::Stems {
                    egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                        for track in &self.project.tracks {
                            let mut enabled = options.tracks.contains(&track.id);
                            if ui.checkbox(&mut enabled, &track.name)
                                .help("CHANNEL STEM", "include this channel. a group stem already contains its children.")
                                .changed() {
                                if enabled { options.tracks.insert(track.id); }
                                else { options.tracks.remove(&track.id); }
                            }
                        }
                    });
                }
                let whole_song = options.range == ExportRange::Song;
                let mut ending = whole_song && options.until_silence;
                if ui.add_enabled(whole_song,
                    egui::Checkbox::new(&mut ending, format!("keep the ending until it is silent (max {limit} s)")))
                    .help("KEEP THE ENDING", "add what rings on after the last clip, up to ten seconds or as long as a device asks for. stems share the longest ending. a loop bracket or clip range keeps its exact length.")
                    .changed() {
                    options.until_silence = ending;
                    self.set_export_ending(ending);
                }
                ui.horizontal(|ui| {
                    ui.label("sample rate");
                    egui::ComboBox::from_id_salt("export-rate")
                        .selected_text(options.rate.map_or_else(|| "project".into(), |rate| format!("{rate} Hz")))
                        .show_ui(ui, |ui| { eg_menu_body(ui);
                            ui.selectable_value(&mut options.rate, None, "project");
                            for rate in [44_100, 48_000, 96_000] {
                                ui.selectable_value(&mut options.rate, Some(rate), format!("{rate} Hz"));
                            }
                        }).response.help("SAMPLE RATE", "choose the project sample rate or resample the exported audio.");
                });
                if options.format == ExportFormat::Mp3Cbr {
                    egui::ComboBox::from_id_salt("export-mp3-bitrate")
                        .selected_text(format!("{} kbps", options.mp3_bitrate))
                        .show_ui(ui, |ui| { eg_menu_body(ui);
                            for bitrate in [128, 160, 192, 224, 256, 320] {
                                ui.selectable_value(&mut options.mp3_bitrate, bitrate, format!("{bitrate} kbps"));
                            }
                        }).response.help("MP3 BITRATE", "choose a constant mp3 bitrate.");

                }
                if options.format.bits().is_some() {
                    ui.horizontal(|ui| {
                        ui.label("dither");
                        eg_tab(ui, &mut options.dither, DitherMode::Truncation, "off").help("DITHER OFF", "quantize without adding noise.");
                        eg_tab(ui, &mut options.dither, DitherMode::Tpdf, eg_legend("TPDF")).help("TPDF", "add low-level noise to decorrelate quantization distortion.");
                        eg_tab(ui, &mut options.dither, DitherMode::TpdfShaped, "noise shaped").help("NOISE SHAPED", "move more of the quantization noise toward higher frequencies.");
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("normalize");
                    let before_normalize = options.normalize;
                    eg_tab(ui, &mut options.normalize, ExportNormalize::Off, "off").help("NORMALIZE OFF", "keep the rendered level; the default for every export, including a mastered mix.");
                    eg_tab(ui, &mut options.normalize, ExportNormalize::Peak, "−0.1 dBTP").help("PEAK NORMALIZE", "raise or lower the finished file to an estimated true peak of −0.1 dbtp after resampling.");
                    eg_tab(ui, &mut options.normalize, ExportNormalize::Loudness, eg_legend("LUFS")).help("LOUDNESS NORMALIZE", "match an integrated loudness target, limited by the true-peak ceiling, after resampling.");
                    if options.normalize != before_normalize {
                        self.export_normalization_selection(&mut options);
                    }
                    if options.normalize == ExportNormalize::Loudness {
                        ui.add(egui::DragValue::new(&mut options.target_lufs).range(-70.0..=0.0).speed(0.1).suffix(" LUFS")).help("LOUDNESS TARGET", "set the target integrated loudness; no universal target is assumed.");
                    }
                });
                if let Some(warning) = self.export_master_normalize_conflict(&options) {
                    ui.add(egui::Label::new(egui::RichText::new(warning).color(EG_EMBER_HI).size(10.0)).wrap());
                    ui.add_enabled(options.normalize != ExportNormalize::Off,
                        egui::Checkbox::new(&mut options.confirm_master_normalize, "confirm extra gain after the master chain anyway"))
                        .help("EXTRA MASTER GAIN", "must be ticked explicitly when normalization is on and the master chain is active. the finished file is measured again after encoding.");
                }
            }
            export = ui.button(if options.format == ExportFormat::Midi { "save midi…" } else { "choose folder and export…" }).help("START EXPORT", "choose where to save the exported files.").clicked();
        });
        if export && options.format == ExportFormat::Midi {
            self.export_midi_file(options.content != ExportContent::Selected);
        } else if export {
            // Keep the dialog until an export starts, so a cancelled folder
            // window returns to the same choices.
            if let Err(error) = self.start_arrangement_export(options.clone(), None) {
                self.error = Some(error);
            } else {
                let options = options.clone();
                self.choose_folder("Export folder", move |studio, folder| {
                    match studio.start_arrangement_export(options, Some(folder)) {
                        Ok(()) => studio.export_dialog = None,
                        Err(error) => studio.error = Some(error),
                    }
                });
            }
            self.export_dialog = Some(options);
        } else if open {
            self.export_dialog = Some(options);
        }
    }

    pub(super) fn arrangement_export_selection(&self) -> Option<(i64, i64)> {
        if self.view != View::Arrangement {
            return None;
        }
        let mut clips = self
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| {
                self.arrangement_selection.contains(&clip.id) || self.selected_clip == Some(clip.id)
            });
        let clip = clips.next()?;
        let start = clip.start.ticks();
        let end = start.saturating_add(clip.duration.ticks());
        Some(clips.fold((start, end), |(first, last), clip| {
            let start = clip.start.ticks();
            (
                first.min(start),
                last.max(start.saturating_add(clip.duration.ticks())),
            )
        }))
    }

    /// Check the choices and, given a folder, start the export. The project
    /// may change while the folder window is open, so both calls check.
    fn start_arrangement_export(
        &mut self,
        mut options: ExportOptions,
        folder: Option<PathBuf>,
    ) -> Result<(), String> {
        if self.export_job.is_some()
            || self.track_print_job.is_some()
            || self.audio_take_present()
            || self.midi_take_present()
        {
            return Err("finish recording or the current render first".into());
        }
        options.until_silence &= options.range == ExportRange::Song;
        self.confirm_extra_master_normalization(&options)?;
        let (start, end) = match options.range {
            ExportRange::Song => {
                let paths = self
                    .project
                    .tracks
                    .iter()
                    .filter_map(|track| track.frozen.as_ref())
                    .map(|frozen| self.frozen_media_path(frozen))
                    .collect();
                let frozen = self.frozen_end_frame(paths)?;
                let song = (self.max_project_seconds().max(0.2) * f64::from(self.sample_rate))
                    .ceil() as u64;
                (0, song.max(frozen))
            }
            ExportRange::Loop => {
                let bracket = self
                    .project
                    .arrangement_loop
                    .filter(|bracket| bracket.is_valid())
                    .ok_or("set an arrangement loop bracket")?;
                (
                    self.tick_to_frame(bracket.start.ticks()),
                    self.tick_to_frame(bracket.end.ticks()),
                )
            }
            ExportRange::Selection => {
                let bounds = self
                    .arrangement_export_selection()
                    .ok_or("select arrangement clips for the export range")?;
                (self.tick_to_frame(bounds.0), self.tick_to_frame(bounds.1))
            }
        };
        if start >= end {
            return Err("nothing to export in the chosen range".into());
        }
        let rate = options.rate.unwrap_or(self.sample_rate);
        if matches!(options.format, ExportFormat::Mp3V0 | ExportFormat::Mp3Cbr)
            && ![32_000, 44_100, 48_000].contains(&rate)
        {
            return Err("choose 44.1 kHz or 48 kHz for mp3 export".into());
        }
        let title = export_media_name(&self.project.name, 112);
        let extension = options.format.extension();
        let selection = |clip: &Clip| {
            self.arrangement_selection.contains(&clip.id) || self.selected_clip == Some(clip.id)
        };
        let mut outputs = Vec::new();
        if options.content == ExportContent::Mix {
            outputs.push(ExportOutput {
                channel: None,
                name: format!("{title}.{extension}"),
            });
        } else {
            for track in &self.project.tracks {
                let enabled = match options.content {
                    ExportContent::Selected => {
                        self.selected_track == Some(track.id)
                            || self.selected_tracks.contains(&track.id)
                            || track.clips.iter().any(selection)
                    }
                    ExportContent::Stems => options.tracks.contains(&track.id),
                    ExportContent::Mix => false,
                };
                if !enabled {
                    continue;
                }
                let base = format!("{title} - {}", export_media_name(&track.name, 112));
                let mut name = format!("{base}.{extension}");
                for index in 2.. {
                    if !outputs.iter().any(|output| output.name == name) {
                        break;
                    }
                    name = format!("{base} {index}.{extension}");
                }
                outputs.push(ExportOutput {
                    channel: Some(track.id),
                    name,
                });
            }
        }
        if outputs.is_empty() {
            return Err("select one or more channels to export".into());
        }
        let Some(destination) = folder else {
            return Ok(());
        };
        if outputs
            .iter()
            .any(|output| destination.join(&output.name).exists())
        {
            return Err("an output file already exists. choose a different folder.".into());
        }
        self.error = None;
        self.capture_live_plugin_states(None);
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        let stage = destination.join(format!(".rusty-export-{}-{stamp}", std::process::id()));
        fs::create_dir(&stage).map_err(export_error)?;
        self.export_job = Some(ArrangementExportJob {
            options,
            project: self.project.clone(),
            rate: self.sample_rate,
            project_path: self.project_path.clone(),
            start,
            end,
            outputs,
            rendered: Vec::new(),
            completed: Vec::new(),
            stage,
            destination,
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(AtomicU64::new(0)),
            result: None,
            free: free_space,
        });
        Ok(())
    }

    pub(super) fn poll_arrangement_export(&mut self) {
        let Some(mut job) = self.export_job.take() else {
            return;
        };
        let result = if let Some(receiver) = &job.result {
            match receiver.try_recv() {
                Ok(Ok(step)) => {
                    match step {
                        ExportStep::Rendered(frames, cut) => job.rendered.push((frames, cut)),
                        ExportStep::Encoded(mut summary) => {
                            summary.ending_cut = job
                                .rendered
                                .get(job.completed.len())
                                .is_some_and(|&(_, cut)| cut);
                            job.completed.push(summary);
                        }
                    }
                    job.result = None;
                    Ok(())
                }
                Ok(Err(error)) => Err(error),
                Err(export_mpsc::TryRecvError::Empty) => {
                    self.export_job = Some(job);
                    return;
                }
                Err(export_mpsc::TryRecvError::Disconnected) => {
                    Err("export worker disconnected".into())
                }
            }
        } else {
            Ok(())
        };
        let result = result.and_then(|()| export_cancelled(&job.cancel));
        let result = if result.is_ok() && job.completed.len() < job.outputs.len() {
            match self.launch_export_output(&mut job) {
                Ok(()) => {
                    self.export_job = Some(job);
                    return;
                }
                Err(error) => Err(error),
            }
        } else {
            result.and_then(|()| publish_export_outputs(&job))
        };
        match result {
            Ok(()) => {
                self.status = format!("exported {} file(s)", job.outputs.len());
                if job.completed.iter().any(|file| file.ending_cut) {
                    self.status += ", but the ending is cut off at the limit";
                }
                self.export_summary = Some(
                    job.outputs
                        .iter()
                        .zip(&job.completed)
                        .map(|(output, measurement)| (output.name.clone(), *measurement))
                        .collect(),
                );
            }
            Err(error) => {
                self.status = if job.cancel.load(Ordering::Relaxed) {
                    "export cancelled".into()
                } else {
                    "export failed".into()
                };
                self.error = Some(export_failure(error));
            }
        }
    }

    fn launch_export_output(&mut self, job: &mut ArrangementExportJob) -> Result<(), String> {
        if self.sample_rate != job.rate || self.project_path != job.project_path {
            return Err("the project path or sample rate changed during export".into());
        }
        let options = job.options.clone();
        let tail_mode = options.until_silence;
        let encode_staged = tail_mode && job.rendered.len() == job.outputs.len();
        let index = if tail_mode && !encode_staged {
            job.rendered.len()
        } else {
            job.completed.len()
        };
        let output = &job.outputs[index];
        let path = job.stage.join(&output.name);
        let pcm = job.stage.join(format!(".source-{index}.wav"));
        let source_rate = job.rate;
        let cancel = Arc::clone(&job.cancel);
        job.progress.store(0, Ordering::Relaxed);
        let (sender, receiver) = export_mpsc::channel();
        if encode_staged {
            let frames = job
                .rendered
                .iter()
                .map(|&(frames, _)| frames)
                .max()
                .ok_or("missing staged audio")?;
            std::thread::spawn(move || {
                let result = write_export_pcm(
                    &pcm,
                    &path,
                    frames,
                    options.rate.unwrap_or(source_rate),
                    &options,
                    &cancel,
                )
                .map(ExportStep::Encoded);
                let _ = fs::remove_file(pcm);
                let _ = sender.send(result);
            });
            job.result = Some(receiver);
            return Ok(());
        }
        let mut project = job.project.clone();
        if output.channel.is_some() && !options.with_master {
            project.master = Default::default();
        }
        let previous = std::mem::replace(&mut self.project, project);
        let view = std::mem::replace(&mut self.view, View::Arrangement);
        let compiled = self.compiled_plugin_export_channel(output.channel);
        let schedule = self.export_schedule_ending_at(job.end);
        self.view = view;
        self.project = previous;
        let compiled = compiled?;
        let tail = match (tail_mode, options.range) {
            (true, _) => (u64::from(source_rate) * ENDING_LIMIT_SECONDS).max(compiled.tail_frames),
            (_, ExportRange::Song) => compiled.tail_frames + u64::from(source_rate) / 2,
            _ => 0,
        };
        let start = job.start;
        let nominal = job.end - start;
        let frames = nominal.saturating_add(tail);
        if frames > MAX_WAV_FRAMES {
            discard_plugin_export(compiled);
            return Err("render exceeds the wav staging size limit".into());
        }
        // Listen on past the limit without writing. A limit that falls in the
        // quiet between two repeats still cuts the ending.
        let heard = frames
            + if tail_mode {
                u64::from(source_rate) * ENDING_LIMIT_SECONDS
            } else {
                0
            };
        let progress = Arc::clone(&job.progress);
        let unclamped = output.channel.is_some() || options.normalize != ExportNormalize::Off;
        // Once, before the first render. Later the job's own files are in the way.
        let space = (job.rendered.is_empty() && job.completed.is_empty()).then(|| {
            let least = match (tail_mode, options.range) {
                (true, _) => u64::from(source_rate) * ENDING_LIMIT_SECONDS,
                (_, ExportRange::Song) => u64::from(source_rate) / 2,
                _ => 0,
            };
            ExportSpace {
                files: job.outputs.len() as u64,
                // Kept until silence, a file may end with the song.
                file_frames: if tail_mode { nominal } else { nominal + least },
                first_frames: frames,
                other_frames: nominal + least,
                together: tail_mode,
                rate: source_rate,
            }
            .needed(&options)
        });
        let stage = job.stage.clone();
        let free = job.free;
        job.result = Some(receiver);
        std::thread::spawn(move || {
            let result = (|| {
                if let Some(space) = space
                    && let Err(error) = check_export_space(free(&stage), space)
                {
                    discard_plugin_export(compiled);
                    return Err(error);
                }
                let mut writer =
                    match hound::WavWriter::create(&pcm, export_wav_spec(source_rate, None)) {
                        Ok(writer) => writer,
                        Err(error) => {
                            discard_plugin_export(compiled);
                            return Err(error.to_string());
                        }
                    };
                let mut written = 0;
                // The loudest sample up to the limit, and past it.
                let mut loudest = 0.0_f32;
                let mut beyond = 0.0_f32;
                stream_export(compiled, &schedule, start, heard, unclamped, |samples| {
                    export_cancelled(&cancel)?;
                    for pair in samples.chunks_exact(2) {
                        written += 1;
                        let level = pair[0].abs().max(pair[1].abs());
                        if written > frames {
                            beyond = beyond.max(level);
                            continue;
                        }
                        loudest = loudest.max(level);
                        writer.write_sample(pair[0]).map_err(export_error)?;
                        writer.write_sample(pair[1]).map_err(export_error)?;
                    }
                    let scale = if tail_mode { 1000 } else { 750 };
                    progress.store(written.saturating_mul(scale) / heard, Ordering::Relaxed);
                    Ok(())
                })?;
                writer.finalize().map_err(export_error)?;
                if tail_mode {
                    // Normalizing turns a quiet file up, and its ending with it.
                    let silence = match options.normalize {
                        ExportNormalize::Off => 0.0001,
                        _ => loudest * 0.0001,
                    };
                    let last_audible = last_audible_frame(&pcm, nominal, silence)?;
                    let end = if last_audible > nominal {
                        (last_audible + u64::from(source_rate) / 10).min(frames)
                    } else {
                        nominal
                    };
                    Ok(ExportStep::Rendered(end, beyond > silence))
                } else {
                    let result = write_export_pcm(
                        &pcm,
                        &path,
                        frames,
                        options.rate.unwrap_or(source_rate),
                        &options,
                        &cancel,
                    )
                    .map(ExportStep::Encoded);
                    let _ = fs::remove_file(pcm);
                    result
                }
            })();
            let _ = sender.send(result);
        });
        Ok(())
    }
}

/// What to say when the limit cut off a sound, and how to keep all of it.
fn cut_ending_warning(files: &[(String, ExportMeasurement)]) -> Option<String> {
    let cut: Vec<_> = files
        .iter()
        .filter(|(_, file)| file.ending_cut)
        .map(|(name, _)| name.as_str())
        .collect();
    let (last, first) = cut.split_last()?;
    let names = match cut.len() {
        1 => (*last).to_owned(),
        2 | 3 => format!("{} and {last}", first.join(", ")),
        count => format!("{} and {} more", cut[..3].join(", "), count - 3),
    };
    Some(format!(
        "the ending is cut off in {names}: it still sounded at the limit. for all of it, drag the loop bracket from the start of the song to past the last echo, then export the loop bracket."
    ))
}

fn publish_export_outputs(job: &ArrangementExportJob) -> Result<(), String> {
    let mut published = Vec::new();
    for output in &job.outputs {
        let destination = job.destination.join(&output.name);
        if let Err(error) = fs::hard_link(job.stage.join(&output.name), &destination) {
            for path in published {
                let _ = fs::remove_file(path);
            }
            return Err(format!("publish {}: {error}", output.name));
        }
        published.push(destination);
    }
    Ok(())
}

#[cfg(test)]
mod export_job_tests {
    use super::*;

    #[test]
    fn stem_job_preserves_common_tail_and_cancel_discards_every_file() {
        let directory =
            std::env::temp_dir().join(format!("rusty-export-job-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("export job", Tempo::default());
        let wav = directory.join("fixture.wav");
        write_export_wav(
            &wav,
            48_000,
            None,
            DitherMode::Truncation,
            std::iter::once(Ok(vec![0.25; 4096])),
        )
        .unwrap();
        for (track_id, start, end) in [(1, 0, 90), (2, 20, 100)] {
            let mut track = Track::new(track_id, format!("Track {track_id}"), TrackKind::Audio);
            track
                .clips
                .push(printed_clip(track_id + 2, wav.clone(), start, end));
            studio.project.tracks.push(track);
        }

        for (index, cancelled) in [true, false].into_iter().enumerate() {
            let stage = directory.join(format!(".stage-{index}"));
            fs::create_dir(&stage).unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            studio.export_job = Some(ArrangementExportJob {
                options: ExportOptions {
                    content: ExportContent::Stems,
                    until_silence: true,
                    ..ExportOptions::default()
                },
                project: studio.project.clone(),
                rate: 48_000,
                project_path: None,
                start: 0,
                end: 1000,
                outputs: [1, 2]
                    .into_iter()
                    .map(|id| ExportOutput {
                        channel: Some(id),
                        name: format!("stem-{id}.wav"),
                    })
                    .collect(),
                rendered: Vec::new(),
                completed: Vec::new(),
                stage: stage.clone(),
                destination: directory.clone(),
                cancel: Arc::clone(&cancel),
                progress: Arc::new(AtomicU64::new(0)),
                result: None,
                free: free_space,
            });
            studio.poll_arrangement_export();
            cancel.store(cancelled, Ordering::Relaxed);
            let limit = Instant::now() + Duration::from_secs(60);
            while studio.export_job.is_some() {
                assert!(Instant::now() < limit, "export timed out");
                studio.poll_arrangement_export();
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(!stage.exists());
            if cancelled {
                assert_eq!(studio.status, "export cancelled");
                assert!(!directory.join("stem-1.wav").exists());
                assert!(!directory.join("stem-2.wav").exists());
            } else {
                let durations: Vec<_> = (1..=2)
                    .map(|id| {
                        hound::WavReader::open(directory.join(format!("stem-{id}.wav")))
                            .unwrap()
                            .duration()
                    })
                    .collect();
                assert_eq!(durations, [7300, 7300]);
                assert_eq!(studio.export_summary.as_ref().unwrap().len(), 2);
            }
        }
        fs::remove_dir_all(directory).unwrap();
    }
}

#[cfg(test)]
mod master_export_guard_tests {
    use super::*;

    #[test]
    fn normalization_warns_for_effective_master_volume_automation() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("automated master", Tempo::default());
        let mut lane = daw_core::AutomationLane::new(AutomationTarget::MasterVolume);
        lane.set_point(MusicalTime::from_ticks(0), 1.0);
        lane.set_point(MusicalTime::from_ticks(960), 1.2);
        studio.project.master.automation.push(lane);
        let mut options = ExportOptions {
            normalize: ExportNormalize::Peak,
            ..ExportOptions::default()
        };
        assert!(studio.export_master_normalize_conflict(&options).is_some());

        options.normalize = ExportNormalize::Off;
        assert!(studio.export_master_normalize_conflict(&options).is_none());
        options.normalize = ExportNormalize::Peak;
        options.content = ExportContent::Stems;
        options.with_master = false;
        assert!(studio.export_master_normalize_conflict(&options).is_none());
        options.with_master = true;
        assert!(studio.export_master_normalize_conflict(&options).is_some());
        studio.project.master.automation[0].enabled = false;
        assert!(studio.export_master_normalize_conflict(&options).is_none());
        studio.project.master.automation[0].enabled = true;
        studio.project.master.automation[0].points.clear();
        assert!(studio.export_master_normalize_conflict(&options).is_none());
        studio.project.master.automation[0].set_point(MusicalTime::from_ticks(0), 1.0);
        assert!(studio.export_master_normalize_conflict(&options).is_none());
        let mut later = daw_core::AutomationLane::new(AutomationTarget::MasterVolume);
        later.set_point(MusicalTime::from_ticks(0), 0.5);
        studio.project.master.automation.push(later);
        assert!(
            studio.export_master_normalize_conflict(&options).is_none(),
            "only the first active lane is compiled"
        );
    }

    fn mastered_studio() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("master guard", Tempo::default());
        daw_core::apply_recipe(
            &mut studio.project,
            daw_core::RecipeTarget::Master,
            daw_core::MasteringRecipe::CleanFinish,
            false,
        )
        .unwrap();
        studio
    }

    #[test]
    fn mastered_export_defaults_to_unchanged_gain_and_requires_explicit_extra_normalization() {
        let mut studio = mastered_studio();
        studio.open_arrangement_export();
        let options = studio.export_dialog.clone().expect("export dialog open");
        assert!(
            matches!(options.normalize, ExportNormalize::Off),
            "mastered export opens with unchanged gain"
        );
        assert!(!options.confirm_master_normalize);
        assert!(studio.export_master_normalize_conflict(&options).is_none());
        studio.export_dialog = None;

        let mut peak = ExportOptions {
            normalize: ExportNormalize::Peak,
            ..ExportOptions::default()
        };
        assert!(studio.export_master_normalize_conflict(&peak).is_some());
        assert!(
            studio.confirm_extra_master_normalization(&peak).is_err(),
            "extra gain is blocked without explicit confirmation"
        );
        // Explicit confirm allows it; a default (Off) never warns.
        peak.confirm_master_normalize = true;
        assert!(studio.confirm_extra_master_normalization(&peak).is_ok());
        let off = ExportOptions::default();
        assert!(studio.confirm_extra_master_normalization(&off).is_ok());

        // A limiter stem with master excluded has no master conflict.
        let mut stem_without_master = ExportOptions {
            content: ExportContent::Stems,
            normalize: ExportNormalize::Peak,
            ..ExportOptions::default()
        };
        assert!(
            studio
                .export_master_normalize_conflict(&stem_without_master)
                .is_none()
        );
        stem_without_master.with_master = true;
        assert!(
            studio
                .export_master_normalize_conflict(&stem_without_master)
                .is_some()
        );
    }

    #[test]
    fn changing_normalize_clears_a_previous_master_confirmation() {
        let mut studio = mastered_studio();
        let mut options = ExportOptions {
            normalize: ExportNormalize::Peak,
            confirm_master_normalize: true,
            ..ExportOptions::default()
        };
        studio.export_normalization_selection(&mut options);
        assert!(!options.confirm_master_normalize);
    }
}

#[cfg(test)]
#[path = "studio_export_dialog_tests.rs"]
mod ending_tests;
