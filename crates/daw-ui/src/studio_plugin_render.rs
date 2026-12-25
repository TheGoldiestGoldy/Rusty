// SPDX-License-Identifier: GPL-3.0-or-later
// Bundle selection for isolated live inserts and offline clip renders.

use super::*;

/// A selected AudioClip may represent only a portion of the original source,
/// with gain/fades. Send precisely that audio to the isolated plugin worker.
pub(super) struct AudioRenderInput {
    pub(super) samples: Arc<[StereoFrame]>,
    pub(super) rate: u32,
    pub(super) frames: u64,
    pub(super) offset: u64,
    pub(super) gain: f32,
    pub(super) fade_in_ms: u32,
    pub(super) fade_out_ms: u32,
    pub(super) play: daw_engine::ClipPlayback,
}

fn write_audio_clip_input(path: &Path, clip: &AudioRenderInput) -> Result<(), String> {
    if clip.frames == 0 || clip.frames > clip.rate as u64 * 60 * 10 {
        return Err("offline plugin processing is limited to 10 minutes per clip".into());
    }
    let mut builder = GraphBuilder::new(clip.rate);
    builder.add_node(NodeSpec::audio(
        1,
        Source::TrimmedSamples {
            frames: Arc::clone(&clip.samples),
            start_frame: 0,
            end_frame: clip.frames,
            source_offset_frames: clip.offset,
            gain: clip.gain,
            fade_in_frames: clip.fade_in_ms as u64 * clip.rate as u64 / 1000,
            fade_out_frames: clip.fade_out_ms as u64 * clip.rate as u64 / 1000,
            play: clip.play,
        },
    ));
    builder.add_node(NodeSpec::master(MASTER_ID));
    builder.route(1, MASTER_ID, 1.0);
    let mut graph = builder
        .build()
        .map_err(|e| format!("build plugin input graph: {e:?}"))?;
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: clip.rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(path, spec)
        .map_err(|e| format!("write plugin source clip: {e}"))?;
    for frame in 0..clip.frames {
        let sample = graph.render_frame(frame);
        wav.write_sample(sample.left).map_err(|e| e.to_string())?;
        wav.write_sample(sample.right).map_err(|e| e.to_string())?;
    }
    wav.finalize().map_err(|e| e.to_string())
}

/// The files one offline render creates. A `None` is not ours to remove.
struct RenderFiles {
    request: Option<PathBuf>,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
}

impl Drop for RenderFiles {
    fn drop(&mut self) {
        for path in [&self.request, &self.input, &self.output]
            .into_iter()
            .flatten()
        {
            let _ = fs::remove_file(path);
        }
    }
}

/// The body of the render worker. The files are cleared before the answer is
/// sent, and also before the channel closes if `work` panics.
fn run_render_job(
    files: RenderFiles,
    tx: mpsc::Sender<Result<PathBuf, String>>,
    work: impl FnOnce() -> Result<PathBuf, String>,
) {
    // A local, so that it is dropped before the `tx` parameter.
    let mut files = files;
    let result = work();
    if result.is_ok() {
        files.output = None;
    }
    drop(files);
    let _ = tx.send(result);
}

impl Studio {
    pub(super) fn plugin_render_start(&mut self) {
        if self.plugin_catalog.rendering() {
            self.status = "a plugin render is already running".into();
            return;
        }
        let Some(plugin) = self.plugin_catalog.selected().cloned() else {
            self.error = Some("select a native linux clap, vst2 or vst3 plugin first".into());
            return;
        };
        if let Some(reason) = self.plugin_manager.blocked_reason(&plugin) {
            self.error = Some(format!("plug-in unavailable: {reason}"));
            return;
        }
        let is_vst3 = plugin.extension().is_some_and(|e| e == "vst3");
        let is_clap = plugin.extension().is_some_and(|e| e == "clap");
        if is_clap && self.plugin_catalog.class_id().is_none() {
            self.error = Some("choose a clap plugin class from the scan list first".into());
            return;
        }
        let is_vst2 = plugin.extension().is_some_and(|e| e == "so");
        let is_lv2 = plugin.extension().is_some_and(|e| e == "lv2");
        if is_lv2 && self.plugin_catalog.class_id().is_none() {
            self.error = Some("choose an lv2 plug-in from the scan list first".into());
            return;
        }
        if !plugin.exists() || !(is_vst3 || is_vst2 || is_clap || is_lv2) {
            self.error = Some("selected native clap/vst2/vst3/lv2 plugin no longer exists".into());
            return;
        }
        let Some((_, clip)) = self.selected_clip_pair().map(|(t, c)| (t.id, c.clone())) else {
            self.error = Some("select an audio or midi clip to process with the plug-in".into());
            return;
        };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let output_dir = home.join("Music/Rusty Plugin Renders");
        if let Err(e) = fs::create_dir_all(&output_dir) {
            self.error = Some(format!("cannot create plugin render directory: {e}"));
            return;
        }
        let cache_dir = home.join(".cache/rustie");
        if let Err(e) = fs::create_dir_all(&cache_dir) {
            self.error = Some(format!("cannot create plugin cache: {e}"));
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |v| v.as_millis());
        let out = output_dir.join(format!("Plugin-{now}-{}.wav", clip.id));
        let request = cache_dir.join(format!("render-{now}-{}.json", clip.id));
        let bpm = self
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |t| t.bpm());
        let (kind, input, prepared_audio) = match &clip.kind {
            ClipKind::Audio(audio) => {
                let Some(cached) = self.media.get(&audio.source) else {
                    self.error = Some(format!(
                        "audio source has no decoded waveform: {}",
                        audio.source.display()
                    ));
                    return;
                };
                let length = self.tick_to_frame(clip.duration.ticks()).max(1);
                let samples = match cached.resident_frames() {
                    Ok(samples) => samples,
                    Err(error) => {
                        self.error = Some(error);
                        return;
                    }
                };
                let prepared = AudioRenderInput {
                    samples,
                    rate: self.sample_rate,
                    frames: length,
                    offset: audio.source_offset_frames,
                    gain: audio.gain,
                    fade_in_ms: audio.fade_in_ms,
                    fade_out_ms: audio.fade_out_ms,
                    play: daw_engine::ClipPlayback::new(audio.reversed, audio.playback_rate()),
                };
                (
                    if is_lv2 {
                        "render-lv2-effect"
                    } else if is_clap {
                        "render-clap-effect"
                    } else if is_vst3 {
                        "render-effect"
                    } else {
                        "render-vst2-effect"
                    },
                    cache_dir.join(format!("clip-input-{now}-{}.wav", clip.id)),
                    Some(prepared),
                )
            }
            ClipKind::Midi(midi) => {
                let to_frame = |ticks: i64| {
                    (ticks as f64 / PPQ as f64 * 60.0 / bpm * 48_000.0)
                        .round()
                        .max(0.0) as u64
                };
                let mut events = Vec::new();
                for note in &midi.notes {
                    // Notes hidden by a trim (before the clip start or past its
                    // end) stay silent, as in playback.
                    if note.muted || !(0..clip.duration.ticks()).contains(&note.start.ticks()) {
                        continue;
                    }
                    events.push(serde_json::json!({
                        "frame": to_frame(note.start.ticks()),
                        "note": note.pitch, "velocity": note.velocity, "on": true
                    }));
                    events.push(serde_json::json!({
                        "frame": to_frame(note.start.ticks().saturating_add(note.duration.ticks())
                            .min(clip.duration.ticks())),
                        "note": note.pitch, "velocity": 0, "on": false
                    }));
                }
                let content = serde_json::json!({
                    "length_frames": to_frame(clip.duration.ticks()).max(1),
                    "bpm": bpm,
                    "events": events
                });
                if let Err(e) = fs::write(&request, content.to_string()) {
                    self.error = Some(format!("write render request: {e}"));
                    return;
                }
                (
                    if is_lv2 {
                        "render-lv2-midi"
                    } else if is_clap {
                        "render-clap-midi"
                    } else if is_vst3 {
                        "render-midi"
                    } else {
                        "render-vst2-midi"
                    },
                    request.clone(),
                    None,
                )
            }
        };
        // From here every way out, this function's or the worker's, clears them.
        let files = RenderFiles {
            request: matches!(clip.kind, ClipKind::Midi(_)).then(|| request.clone()),
            input: prepared_audio.is_some().then(|| input.clone()),
            output: (!out.exists()).then(|| out.clone()),
        };
        let worker = match crate::plugin_worker_path() {
            Ok(worker) => worker,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if !worker.is_file() {
            self.error = Some(format!(
                "plug-in worker missing: {}. build with cargo build --release -p daw-plugin-host",
                worker.display()
            ));
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.plugin_catalog.render_started(rx);
        self.status = format!(
            "rendering selected clip with {} (separate plug-in worker)…",
            plugin.file_name().unwrap_or_default().to_string_lossy()
        );
        self.error = None;
        let selected_clap_class = self.plugin_catalog.class_id().cloned();
        let limited = plugin_limits_on();
        let work = move || {
            let prepared = prepared_audio
                .as_ref()
                .map_or(Ok(()), |clip| write_audio_clip_input(&input, clip));
            match prepared {
                Err(error) => Err(error),
                Ok(()) => {
                    let mut command = std::process::Command::new("timeout");
                    limit_plugin_worker(&mut command, limited);
                    command
                        .arg("-k")
                        .arg("3s")
                        .arg("180s")
                        .arg(&worker)
                        .arg(kind)
                        .arg(&plugin)
                        .arg(&input)
                        .arg(&out);
                    if (is_clap || is_lv2)
                        && let Some(id) = selected_clap_class.as_deref()
                    {
                        command.arg(id);
                    }
                    // Tempo-synced effects must see the project tempo, as in playback.
                    if is_lv2 && kind == "render-lv2-effect" {
                        command.arg(bpm.to_string());
                    }
                    let result = command.output();
                    match result {
                        Ok(output) if output.status.success() && out.is_file() => Ok(out.clone()),
                        Ok(output) => Err(format!(
                            "plug-in worker failed (code {:?}): {}",
                            output.status.code(),
                            String::from_utf8_lossy(&output.stderr).trim()
                        )),
                        Err(e) => Err(format!("launch plug-in worker: {e}")),
                    }
                }
            }
        };
        std::thread::spawn(move || run_render_job(files, tx, work));
    }

    pub(super) fn poll_plugin_job(&mut self) {
        if let Some(result) = self.plugin_catalog.take_finished_render() {
            match result {
                Ok(path) => {
                    self.status = format!("plug-in audio render complete: {}", path.display());
                    self.add_audio(path);
                }
                Err(err) => {
                    self.error = Some(err);
                    self.status = "plug-in render failed; original clips untouched".into();
                }
            }
        }
    }

    /// Worker state of a track's live insert: bypassed, missing, failed,
    /// running (with fallback blocks) or idle.
    pub(super) fn live_insert_status(
        &self,
        ui: &mut egui::Ui,
        id: u64,
        saved: &ClapLiveInsert,
        instrument: bool,
    ) {
        if let Some(reason) = self.plugin_manager.blocked_reason(&saved.bundle) {
            ui.colored_label(SUNSET, "unavailable · see manager")
                .help("PLUG-IN MANAGER", reason);
        } else if !saved.enabled {
            ui.weak("bypassed");
        } else if !saved.bundle.exists() {
            ui.colored_label(SUNSET, "assigned bundle missing");
        } else if let Some(error) = self.live_plugin_errors.get(&(id, saved.uid)) {
            ui.colored_label(SUNSET, "plug-in activation failed")
                .help("ERROR", error);
        } else if self.driver.is_none() {
            ui.weak("assigned · engine idle");
        } else {
            let runtimes: Vec<&LivePluginRuntime> = self
                .live_plugin_runtimes
                .values()
                .filter(|runtime| runtime.serves(id, saved))
                .collect();
            if runtimes.is_empty() {
                ui.weak("assigned · worker is idle");
            } else {
                let stopped = runtimes
                    .iter()
                    .filter(|runtime| runtime.bridge.is_finished())
                    .count();
                let missed: u64 = runtimes
                    .iter()
                    .map(|runtime| runtime.missed_blocks.load(Ordering::Relaxed))
                    .sum();
                if stopped == 0 {
                    ui.small(format!("worker active · {missed} fallback blocks"))
                        .help(
                            "WORKER PID",
                            format!(
                                "isolated worker process {}.",
                                runtimes
                                    .iter()
                                    .map(|runtime| runtime.pid.load(Ordering::Relaxed))
                                    .find(|pid| *pid != 0)
                                    .unwrap_or(0)
                            ),
                        );
                } else {
                    ui.colored_label(
                        SUNSET,
                        format!("{stopped} plug-in worker(s) stopped · {missed} fallback blocks"),
                    );
                }
                ui.weak(if instrument {
                    "fallback: silence"
                } else {
                    "fallback: dry audio"
                });
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
        }
    }

    pub(super) fn plugin_device_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("NATIVE PLUG-INS")
                    .strong()
                    .color(ACCENT_BRIGHT)
                    .size(11.0),
            );
            ui.separator();
            ui.small("CLAP  /  VST3  /  VST2");
            if ui
                .small_button("↻ Rescan")
                .help("RESCAN", "look again for installed plug-ins and samples.")
                .clicked()
            {
                self.refresh_library();
            }
        });
        ui.label(egui::RichText::new(
            "choose a bundle to inspect its classes and assign a track insert, or render a selected clip to wav."
        ).size(10.0).color(STUDIO_DIM));
        let plugins: Vec<_> = self
            .visible_plugin_paths()
            .filter(|p| {
                p.extension()
                    .is_some_and(|e| e == "vst3" || e == "so" || e == "clap" || e == "lv2")
            })
            .collect();
        if plugins.is_empty() {
            ui.colored_label(SUNSET, "no loadable bundles indexed. use rescan.");
        }
        let mut choice = None;
        ui.small("PLUG-IN BUNDLE");
        egui::ComboBox::from_id_salt("plugin_render_select")
            .width(330.0)
            .selected_text(
                self.plugin_catalog
                    .selected()
                    .and_then(|p| p.file_name())
                    .map_or_else(
                        || "Choose native CLAP / VST…".into(),
                        |p| p.to_string_lossy().to_string(),
                    ),
            )
            .show_ui(ui, |ui| {
                eg_menu_body(ui);
                for plugin in plugins {
                    let label = plugin
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    if ui
                        .selectable_label(self.plugin_catalog.selected() == Some(plugin), label)
                        .clicked()
                    {
                        choice = Some(plugin.clone());
                    }
                }
            })
            .response
            .help("PLUG-IN", "choose an installed clap, vst2 or vst3 plug-in.");
        if let Some(path) = choice {
            self.select_plugin_bundle(path);
        }
        let format = self
            .plugin_catalog
            .selected()
            .and_then(|p| p.extension()?.to_str());
        let is_clap = format == Some("clap");
        let is_vst3 = format == Some("vst3");
        let is_lv2 = format == Some("lv2");
        let previous_class = self.plugin_catalog.class_id().cloned();
        if is_clap || is_vst3 || is_lv2 {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        !self.plugin_catalog.scanning(),
                        egui::Button::new("inspect classes"),
                    )
                    .help("INSPECT", "read the plug-in's classes in a safe process.")
                    .clicked()
                {
                    self.inspect_plugin_bundle();
                }
                if self.plugin_catalog.scanning() {
                    ui.spinner();
                    ui.label("inspecting plug-in…");
                }
                if !self.plugin_catalog.classes().is_empty() {
                    let selected = self.plugin_catalog.selected_class().cloned();
                    if is_clap || is_lv2 {
                        egui::ComboBox::from_id_salt("rustie_clap_class")
                            .selected_text(selected.as_ref().map_or("select class", |c| &c.name))
                            .show_ui(ui, |ui| {
                                eg_menu_body(ui);
                                let (classes, choice) = self.plugin_catalog.class_choice();
                                for class in classes {
                                    ui.selectable_value(
                                        choice,
                                        Some(class.id.clone()),
                                        &class.name,
                                    );
                                }
                            });
                    } else if let Some(class) = selected {
                        ui.label(&class.name);
                    }
                }
            });
            if previous_class.as_ref() != self.plugin_catalog.class_id() {
                self.select_compatible_track_for_plugin();
            }
            if let Some(class) = self.plugin_catalog.selected_class() {
                let details = [class.vendor.as_str(), class.category.as_str()]
                    .into_iter()
                    .filter(|field| !field.is_empty())
                    .collect::<Vec<_>>()
                    .join("  ·  ");
                ui.label(details).help("CLASS", &class.id);
            }
            if let Some(error) = self.plugin_catalog.scan_error() {
                ui.colored_label(SUNSET, error);
            }
        }
        let bundle_exists = self.plugin_catalog.selected().is_some_and(|p| p.exists());
        let can_render = bundle_exists
            && (!is_clap || self.plugin_catalog.class_id().is_some())
            && (!is_lv2 || self.plugin_catalog.class_id().is_some())
            && !self.plugin_catalog.rendering()
            && self.selected_clip_pair().is_some();
        ui.horizontal(|ui| {
            if ui.add_enabled(can_render,
                egui::Button::new("render selected clip to wav").small())
                .on_disabled_hover_text("select a clip and a class first.")
                .help("RENDER", "render instrument midi or process audio in an isolated worker. creates a separate wav track.")
                .clicked() {
                self.plugin_render_start();
            }
            if self.plugin_catalog.rendering() { ui.spinner(); ui.label("processing…"); }
        });

        ui.separator();
        ui.label(
            egui::RichText::new("LIVE CLAP/VST3 INSTRUMENT / EFFECT · EXPERIMENTAL")
                .size(11.0)
                .strong()
                .color(ACCENT_BRIGHT),
        );
        ui.label(egui::RichText::new(
            "midi tracks take instruments. audio tracks and groups take effects. project save captures native state from running workers that support it."
        ).color(STUDIO_DIM).size(10.0));
        let target_track = self.selected_track.and_then(|id| {
            self.project.tracks.iter().find(|track| {
                track.id == id
                    && matches!(
                        track.kind,
                        TrackKind::Audio | TrackKind::Group | TrackKind::Midi | TrackKind::Return
                    )
            })
        });
        let track_id = target_track.map(|track| track.id);
        let midi_track = target_track.is_some_and(|track| track.kind == TrackKind::Midi);
        let saved_slot = target_track.and_then(|track| {
            track.live_instrument_index().or_else(|| {
                track
                    .effect_slots()
                    .into_iter()
                    .find_map(|slot| match slot {
                        TrackEffectSlot::Plugin(index) => Some(index),
                        TrackEffectSlot::Builtin(_) | TrackEffectSlot::Rack(_) => None,
                    })
            })
        });
        let saved = target_track
            .zip(saved_slot)
            .map(|(track, index)| &track.live_inserts[index]);
        let selected_class = self.plugin_catalog.selected_class();
        let class_fits = target_track
            .zip(selected_class)
            .is_some_and(|(track, class)| {
                (PluginInsertTarget::on_track(track.id)).fits(track, class)
            });
        if selected_class.is_some() && !class_fits && track_id.is_some() {
            ui.weak("select a track compatible with this plug-in class.");
        }
        let same_insert = saved.is_some_and(|insert| {
            Some(&insert.bundle) == self.plugin_catalog.selected()
                && (is_vst3 || Some(&insert.class_id) == self.plugin_catalog.class_id())
        });
        let can_change = self.plugin_graph_editable();
        let mut live_action: Option<&'static str> = None;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(can_change && track_id.is_some() &&
                bundle_exists && class_fits && !same_insert && (is_vst3 || is_clap || is_lv2),
                egui::Button::new(if same_insert { "assigned to track" }
                    else if midi_track && selected_class.is_some_and(|class| class.supports_track(true)) {
                        "assign instrument"
                    } else { "add audio effect" }))
                .help("ASSIGN", "assign this class to the track. the isolated worker starts with the playback graph.")
                .on_disabled_hover_text("inspect the bundle, choose a compatible class and select a track. finish any active take before changing inserts.")
                .clicked() {
                live_action = Some("attach");
            }
            if ui.add_enabled(can_change && saved.is_some(),
                egui::Button::new("remove insert"))
                .help("REMOVE", "remove the live plug-in. built-in effects stay.")
                .clicked() {
                live_action = Some("remove");
            }
        });
        ui.horizontal_wrapped(|ui| {
            if let (Some(saved), Some(id)) = (saved, track_id) {
                let bundle_name = saved
                    .bundle
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                let insert_name = selected_class
                    .filter(|_| same_insert)
                    .map_or(bundle_name.as_ref(), |class| class.name.as_str());
                ui.small(format!("track insert: {insert_name}")).help(
                    "LIVE PLUG-IN",
                    if saved.class_id.is_empty() {
                        bundle_name.as_ref()
                    } else {
                        &saved.class_id
                    },
                );
                if ui
                    .add_enabled(
                        can_change,
                        egui::Button::new(if saved.enabled { "bypass" } else { "enable" }),
                    )
                    .help(
                        "POWER",
                        "bypass or enable the plug-in. its settings are kept.",
                    )
                    .clicked()
                {
                    live_action = Some("toggle");
                }
                let instrument = target_track.and_then(Track::live_instrument_index) == saved_slot;
                self.live_insert_status(ui, id, saved, instrument);
                ui.small(if saved.state.is_some() {
                    "project contains native state"
                } else {
                    "no native state saved"
                });
            } else {
                ui.weak(if midi_track {
                    "no live clap/vst3 instrument on selected midi track"
                } else {
                    "no live effect on selected track"
                });
            }
        });
        match (live_action, track_id) {
            (Some("attach"), Some(id)) => {
                if let (Some(bundle), Some(class)) = (
                    self.plugin_catalog.selected().cloned(),
                    selected_class.cloned(),
                ) {
                    self.insert_plugin_class(PluginInsertTarget::on_track(id), bundle, &class);
                }
            }
            (Some("toggle"), Some(id)) => {
                if saved.is_some_and(|insert| insert.enabled) {
                    self.capture_live_plugin_states(Some(id));
                }
                if let Some(index) = saved_slot
                    && let Some(insert) = self
                        .project
                        .track_mut(id)
                        .and_then(|track| track.live_inserts.get_mut(index))
                {
                    insert.enabled = !insert.enabled;
                    self.dirty = true;
                    self.restart_for_edit();
                }
            }
            (Some("remove"), Some(id)) => {
                self.capture_live_plugin_states(Some(id));
                if let Some(index) = saved_slot
                    && let Some(track) = self.project.track_mut(id)
                {
                    track.remove_live_insert(index);
                    self.live_plugin_errors.retain(|(track, _), _| *track != id);
                    self.dirty = true;
                    self.status = "live plugin effect removed".into();
                    self.restart_for_edit();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod plugin_input_tests {
    use super::*;
    #[test]
    fn isolated_plugin_input_is_exactly_the_selected_gain_adjusted_slice() {
        let samples: Arc<[StereoFrame]> = (0..100)
            .map(|i| StereoFrame {
                left: i as f32 / 100.0,
                right: -(i as f32 / 100.0),
            })
            .collect::<Vec<_>>()
            .into();
        let clip = AudioRenderInput {
            samples,
            rate: 48_000,
            frames: 20,
            offset: 30,
            gain: 0.5,
            fade_in_ms: 0,
            fade_out_ms: 0,
            play: daw_engine::ClipPlayback::NORMAL,
        };
        let file =
            std::env::temp_dir().join(format!("rustie-plugin-input-{}.wav", std::process::id()));
        write_audio_clip_input(&file, &clip).unwrap();
        let mut reader = hound::WavReader::open(&file).unwrap();
        assert_eq!(reader.spec().sample_rate, 48_000);
        let stereo = reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(stereo.len(), 40);
        assert!((stereo[0] - 0.15).abs() < 1e-6);
        assert!((stereo[39] + 0.245).abs() < 1e-6);
        let _ = fs::remove_file(file);
    }
}

#[cfg(test)]
#[path = "studio_plugin_render_tests.rs"]
mod plugin_render_tests;
