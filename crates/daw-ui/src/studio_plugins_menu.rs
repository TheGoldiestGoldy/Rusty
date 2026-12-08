// SPDX-License-Identifier: GPL-3.0-or-later
// Top-bar Plug-ins menu and direct plug-in insertion (maturity 6, items 2-3).
// Picking a plug-in in the Library (or the menu's picker) inspects it in the
// background and inserts it on the selected track: directly when one class
// fits, through a small class picker when several do. The offline render and
// the full plug-in tool now open in their own window from this menu.

/// Plug-in windows opened from the top-bar menu.
#[derive(Default)]
struct PluginWindows {
    /// Searchable "Insert plug-in on selected track" picker.
    picker: bool,
    picker_query: String,
    /// The former bottom-panel plug-in section: bundle, classes, offline
    /// render and the track's live insert.
    tools: bool,
    /// Track waiting for a background class inspection to finish.
    pending_insert: Option<u64>,
    /// Track that needs the user to choose one of several fitting classes.
    class_choice: Option<u64>,
}

/// One folder the plug-in scan searches, with the bundle extensions it
/// looks for there.
#[derive(Clone, Debug, PartialEq)]
struct PluginScanRoot {
    path: PathBuf,
    extensions: &'static [&'static str],
    /// Added by the user in Settings > PLUG-INS.
    user: bool,
}

/// Every bundle extension: user folders may hold any format.
const PLUGIN_EXTENSIONS: [&str; 4] = ["clap", "vst3", "lv2", "so"];

/// The folders every plug-in scan searches: the standard CLAP/VST3/LV2/VST
/// folders, CLAP_PATH, then the user's own folders. The single list used by
/// the boot scan, Rescan and the scan report.
fn plugin_scan_roots(user_folders: &[PathBuf]) -> Vec<PluginScanRoot> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    plugin_scan_roots_from(&home, std::env::var_os("CLAP_PATH"), user_folders)
}

fn plugin_scan_roots_from(
    home: &Path,
    clap_path: Option<std::ffi::OsString>,
    user_folders: &[PathBuf],
) -> Vec<PluginScanRoot> {
    let mut roots = Vec::new();
    for (format_dir, extensions) in [
        ("clap", &["clap"][..]),
        ("vst3", &["vst3"][..]),
        ("lv2", &["lv2"][..]),
        ("vst", &["so"][..]),
    ] {
        for path in [
            home.join(format!(".{format_dir}")),
            Path::new("/usr/lib").join(format_dir),
            Path::new("/usr/local/lib").join(format_dir),
        ] {
            roots.push(PluginScanRoot { path, extensions, user: false });
        }
    }
    if let Some(paths) = clap_path {
        roots.extend(
            std::env::split_paths(&paths)
                .filter(|p| !p.as_os_str().is_empty())
                .map(|path| PluginScanRoot { path, extensions: &["clap"], user: false }),
        );
    }
    for folder in user_folders {
        if !roots.iter().any(|root| root.path == *folder) {
            roots.push(PluginScanRoot { path: folder.clone(), extensions: &PLUGIN_EXTENSIONS, user: true });
        }
    }
    roots
}

/// Bundles found in `roots`, sorted and without duplicates.
fn scan_plugin_roots(roots: &[PluginScanRoot]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in roots {
        for extension in root.extensions {
            discover_plugin_bundles(&root.path, extension, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found
}

fn plugin_format(path: &Path) -> Option<&'static str> {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("clap") => Some("CLAP"),
        Some("vst3") => Some("VST3"),
        Some("so") => Some("VST2"),
        Some("lv2") => Some("LV2"),
        _ => None,
    }
}

impl Studio {
    /// The top-bar Plug-ins menu, next to File, Edit and View.
    fn plugins_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Plug-ins", |ui| {
            if ui
                .button("Rescan plug-ins")
                .help("RESCAN", "Look again for installed CLAP, VST3, VST2 and LV2 plug-ins.")
                .clicked()
            {
                self.refresh_library();
                ui.close();
            }
            if ui
                .add_enabled(
                    self.selected_track.is_some(),
                    egui::Button::new("Insert plug-in on selected track…"),
                )
                .help(
                    "INSERT PLUG-IN",
                    "Search your plug-ins and put one on the selected track. Same as clicking it in the Library.",
                )
                .on_disabled_hover_text("Select a track first.")
                .clicked()
            {
                self.plugin_windows.picker = true;
                ui.close();
            }
            if ui
                .button("Render selected clip through a plug-in…")
                .help(
                    "RENDER",
                    "Process the selected clip offline in an isolated worker and keep the result as a new audio track.",
                )
                .clicked()
            {
                self.plugin_windows.tools = true;
                ui.close();
            }
            if ui
                .add_enabled(
                    self.selected_track.is_some(),
                    egui::Button::new("Show plug-in windows"),
                )
                .help(
                    "PLUG-IN WINDOWS",
                    "Open the plug-in's own window for every plug-in on the selected track.",
                )
                .on_disabled_hover_text("Select a track first.")
                .clicked()
            {
                self.show_track_plugin_windows();
                ui.close();
            }
            ui.separator();
            if ui
                .button("Plug-in folders and scan report…")
                .help("SCAN REPORT", "Opens Settings > PLUG-INS: where Rusty looks for plug-ins, your own folders, and what it found.")
                .clicked()
            {
                self.open_settings(SettingsSection::Plugins);
                ui.close();
            }
            // Room for maturity 3: manager, recently used.
        })
        .response
        .help("PLUG-INS", "Rescan, insert a plug-in, show plug-in windows, render through a plug-in, scan report.");
    }

    /// Start inserting `path` on the selected track. Inspection runs in the
    /// background; the insert lands when it finishes.
    fn request_plugin_insert(&mut self, path: PathBuf) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "Finish the take before changing plug-ins".into();
            return;
        }
        if self.master_selected() {
            self.status =
                "The master takes built-in effects. Put plug-ins on a return or group.".into();
            return;
        }
        let Some(track_id) = self.selected_track.filter(|id| {
            self.project.tracks.iter().any(|track| {
                track.id == *id
                    && matches!(
                        track.kind,
                        TrackKind::Audio | TrackKind::Group | TrackKind::Midi | TrackKind::Return
                    )
            })
        }) else {
            self.status = "Select a track to put the plug-in on".into();
            return;
        };
        match plugin_format(&path) {
            Some("CLAP" | "VST3") => {}
            Some("VST2") => {
                // VST2 bundles only render offline: open that tool for it.
                self.select_plugin_bundle(path);
                self.plugin_windows.tools = true;
                self.status = "VST2 plug-ins render clips offline: choose a clip and Render".into();
                return;
            }
            _ => {
                self.status = "This plug-in format cannot be loaded".into();
                return;
            }
        }
        self.plugin_windows.pending_insert = Some(track_id);
        self.plugin_windows.class_choice = None;
        let already_inspected = self.plugin_selected.as_ref() == Some(&path)
            && self.plugin_scan_job.is_none()
            && !self.plugin_classes.is_empty();
        if already_inspected {
            self.finish_pending_plugin_insert();
        } else {
            self.plugin_selected = Some(path);
            self.inspect_plugin_bundle();
            self.status = "Inspecting plug-in…".into();
        }
    }

    /// Called when a class inspection finishes: insert directly when exactly
    /// one class fits the track, ask when several do.
    fn finish_pending_plugin_insert(&mut self) {
        let Some(track_id) = self.plugin_windows.pending_insert.take() else {
            return;
        };
        let Some(midi) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map(|track| track.kind == TrackKind::Midi)
        else {
            return;
        };
        let Some(bundle) = self.plugin_selected.clone() else {
            return;
        };
        let fits: Vec<PluginClass> = self
            .plugin_classes
            .iter()
            .filter(|class| class.supports_track(midi))
            .cloned()
            .collect();
        let vst3 = plugin_format(&bundle) == Some("VST3");
        match fits.as_slice() {
            [] => {
                self.status = if midi {
                    "This plug-in has no instrument for a MIDI track".into()
                } else {
                    "This plug-in has no audio effect for this track".into()
                };
            }
            // A VST3 insert is per bundle: the host picks its class.
            _ if vst3 => self.insert_live_plugin(track_id, bundle, String::new()),
            [class] => {
                let id = class.id.clone();
                self.selected_class_id = Some(id.clone());
                self.insert_live_plugin(track_id, bundle, id);
            }
            _ => {
                self.plugin_windows.class_choice = Some(track_id);
                self.status = "Choose which part of the plug-in to insert".into();
            }
        }
    }

    /// Put a live CLAP/VST3 insert on a track. A MIDI track has one
    /// instrument (a new one replaces it); audio tracks and groups chain
    /// any number of plug-in effects, in the order they were added.
    fn insert_live_plugin(&mut self, track_id: u64, bundle: PathBuf, class_id: String) {
        let replacing = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(|track| track.kind == TrackKind::Midi && track.live_clap().is_some());
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        let midi = track.kind == TrackKind::Midi;
        let name = bundle.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let insert = ClapLiveInsert {
            uid: 0,
            bundle,
            class_id,
            enabled: true,
            state: None,
            last_touched: None,
        };
        if midi {
            match track.live_inserts.first_mut() {
                Some(first) => *first = insert,
                None => track.live_inserts.push(insert),
            }
        } else {
            track.live_inserts.push(insert);
        }
        self.live_plugin_errors.remove(&track_id);
        self.dirty = true;
        self.status = match (midi, replacing) {
            (true, false) => format!("{name} plays this MIDI track"),
            (false, false) => format!("{name} inserted on the track"),
            (_, true) => format!("{name} replaced the track's plug-in"),
        };
        self.restart_for_edit();
    }

    /// The plug-in windows opened from the top-bar menu and the Library.
    fn plugin_windows_ui(&mut self, ctx: &egui::Context) {
        if self.plugin_windows.tools {
            let mut open = true;
            egui::Window::new("Plug-in tools")
                .id(egui::Id::new("plugin_tools_window"))
                .default_width(460.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    help_region(ui, ui.max_rect(), "PLUG-INS");
                    self.plugin_device_ui(ui);
                });
            self.plugin_windows.tools &= open;
        }
        if self.plugin_windows.picker {
            let mut open = true;
            let mut chosen = None;
            egui::Window::new("Insert plug-in")
                .id(egui::Id::new("plugin_picker_window"))
                .default_width(360.0)
                .default_height(380.0)
                .open(&mut open)
                .show(ctx, |ui| {
                    let target = self
                        .selected_track
                        .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
                        .map_or("no track selected".to_owned(), |track| track.name.clone());
                    ui.label(format!("On: {target}"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.plugin_windows.picker_query)
                            .hint_text("Search plug-ins")
                            .desired_width(f32::INFINITY),
                    )
                    .request_focus();
                    let query = self.plugin_windows.picker_query.trim().to_lowercase();
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for path in self.plugin_paths.iter().filter(|path| {
                            matches!(plugin_format(path), Some("CLAP" | "VST3"))
                                && path
                                    .file_stem()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .to_lowercase()
                                    .contains(&query)
                        }) {
                            let label = format!(
                                "{}  ·  {}",
                                path.file_stem().unwrap_or_default().to_string_lossy(),
                                plugin_format(path).unwrap_or_default()
                            );
                            if ui.selectable_label(false, label).clicked() {
                                chosen = Some(path.clone());
                            }
                        }
                    });
                });
            if let Some(path) = chosen {
                self.request_plugin_insert(path);
                open = false;
            }
            self.plugin_windows.picker &= open;
        }
        if let Some(track_id) = self.plugin_windows.class_choice {
            let mut open = true;
            let mut chosen = None;
            let midi = self
                .project
                .tracks
                .iter()
                .any(|track| track.id == track_id && track.kind == TrackKind::Midi);
            egui::Window::new("Choose plug-in class")
                .id(egui::Id::new("plugin_class_window"))
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label("This plug-in has several parts. Which one goes on the track?");
                    for class in self.plugin_classes.iter().filter(|class| class.supports_track(midi)) {
                        let detail = [class.vendor.as_str(), class.category.as_str()]
                            .into_iter()
                            .filter(|field| !field.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ");
                        if ui
                            .selectable_label(false, &class.name)
                            .help("CLASS", detail)
                            .clicked()
                        {
                            chosen = Some(class.id.clone());
                        }
                    }
                });
            if let Some(class_id) = chosen
                && let Some(bundle) = self.plugin_selected.clone()
            {
                self.selected_class_id = Some(class_id.clone());
                self.insert_live_plugin(track_id, bundle, class_id);
                open = false;
            }
            if !open {
                self.plugin_windows.class_choice = None;
            }
        }
    }
}

#[cfg(test)]
mod plugins_menu_tests {
    use super::*;

    fn studio_with_tracks() -> (Studio, u64, u64) {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx);
        let mut studio = Studio::new(&creation, None);
        studio.project.tracks.clear();
        studio.add_audio_track();
        let audio = studio.selected_track.unwrap();
        studio.add_midi_track();
        let midi = studio.selected_track.unwrap();
        (studio, audio, midi)
    }

    fn class(id: &str, instrument: bool) -> PluginClass {
        PluginClass {
            id: id.into(),
            name: format!("{id} name"),
            vendor: "Vendor".into(),
            category: if instrument { "instrument" } else { "audio-effect" }.into(),
        }
    }

    #[test]
    fn a_single_fitting_class_is_inserted_directly() {
        let (mut studio, audio, _) = studio_with_tracks();
        studio.selected_track = Some(audio);
        let bundle = PathBuf::from("/usr/lib/clap/Comp.clap");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![class("org.comp", false), class("org.synth", true)];
        studio.request_plugin_insert(bundle.clone());
        let insert = studio.project.tracks.iter().find(|t| t.id == audio).unwrap()
            .live_clap().cloned().expect("inserted in one click");
        assert_eq!(insert.bundle, bundle);
        assert_eq!(insert.class_id, "org.comp");
        assert!(studio.plugin_windows.class_choice.is_none());
    }

    #[test]
    fn audio_tracks_chain_plugins_in_order_and_midi_tracks_keep_one_instrument() {
        let (mut studio, audio, midi) = studio_with_tracks();
        for (name, class_id) in [("A", "org.a"), ("B", "org.b")] {
            studio.insert_live_plugin(
                audio,
                PathBuf::from(format!("/usr/lib/clap/{name}.clap")),
                class_id.into(),
            );
        }
        let ids: Vec<_> = studio.project.tracks.iter().find(|t| t.id == audio).unwrap()
            .live_inserts.iter().map(|i| i.class_id.clone()).collect();
        assert_eq!(ids, ["org.a", "org.b"]);
        for class_id in ["org.s1", "org.s2"] {
            studio.insert_live_plugin(midi, PathBuf::from("/usr/lib/clap/S.clap"), class_id.into());
        }
        let synth = studio.project.tracks.iter().find(|t| t.id == midi).unwrap();
        assert_eq!(synth.live_inserts.len(), 1, "a second instrument replaces the first");
        assert_eq!(synth.live_inserts[0].class_id, "org.s2");
    }

    #[test]
    fn several_fitting_classes_ask_which_one() {
        let (mut studio, _, midi) = studio_with_tracks();
        studio.selected_track = Some(midi);
        let bundle = PathBuf::from("/usr/lib/clap/Suite.clap");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![class("org.a", true), class("org.b", true)];
        studio.request_plugin_insert(bundle);
        assert_eq!(studio.plugin_windows.class_choice, Some(midi));
        assert!(studio.project.tracks.iter().find(|t| t.id == midi).unwrap().live_inserts.is_empty());
    }

    #[test]
    fn inspection_result_completes_a_pending_insert() {
        let (mut studio, audio, _) = studio_with_tracks();
        studio.selected_track = Some(audio);
        let bundle = PathBuf::from("/usr/lib/clap/Delay.clap");
        let (sender, receiver) = mpsc::channel();
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_scan_job = Some((bundle.clone(), receiver));
        studio.plugin_windows.pending_insert = Some(audio);
        sender.send(Ok(vec![class("org.delay", false)])).unwrap();
        studio.poll_plugin_scan();
        let insert = studio.project.tracks.iter().find(|t| t.id == audio).unwrap()
            .live_clap().cloned().expect("inserted once inspection finished");
        assert_eq!(insert.class_id, "org.delay");
    }
}
