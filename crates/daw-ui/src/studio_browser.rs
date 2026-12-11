// SPDX-License-Identifier: GPL-3.0-or-later
// Original Slate Studio asset browser. No third-party plugin code is loaded here.
// Search vendor subdirectories but treat a bundle as a single entry. Never descend
// into symlinked directories. An explicitly linked bundle can still be selected.
const BROWSER_SECTIONS: [(BrowserSection, &str, &str); 9] = [
    (BrowserSection::Factory, "Factory", "Show the factory sound library in the list below."),
    (BrowserSection::Instruments, "Instr", "Show Instruments in the list below."),
    (BrowserSection::Effects, "FX", "Show Effects in the list below."),
    (BrowserSection::MidiFx, "MIDI", "Show MIDI effects in the list below."),
    (BrowserSection::Plugins, "Plug", "Show Plugins in the list below."),
    (BrowserSection::Presets, "Presets", "Show factory and user device presets."),
    (BrowserSection::Samples, "Samples", "Show Samples in the list below."),
    (BrowserSection::Places, "Places", "Show Places in the list below."),
    (BrowserSection::All, "All", "Show All content in the list below."),
];

fn discover_plugin_bundles(root: &Path, extension: &str, found: &mut Vec<PathBuf>) {
    let mut pending = vec![(root.to_owned(), 0)];
    let mut directories = 0;
    while let Some((folder, depth)) = pending.pop() {
        directories += 1;
        if directories > 128 { break; }
        let Ok(entries) = fs::read_dir(folder) else { continue };
        for entry in entries.flatten().take(800) {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == extension) {
                found.push(path);
            } else if depth < 3 && entry.file_type().is_ok_and(|kind| kind.is_dir())
                && !entry.file_name().to_string_lossy().starts_with('.') {
                pending.push((path, depth + 1));
            }
        }
    }
}

/// Bounded sample discovery: a giant Downloads folder must not freeze the GUI.
/// Pure file-system work, so the loading window runs it on a worker thread.
/// Bounded discovery of audio samples and .mid files under the Library roots.
fn scan_sample_files(roots: &[PathBuf]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut found = Vec::new();
    let mut midi = Vec::new();
    let mut pending = roots.iter().cloned().map(|path| (path, 0_usize)).collect::<Vec<_>>();
    let mut visited = 0_usize;
    while let Some((dir, depth)) = pending.pop() {
        if visited >= 180 || found.len() >= 2400 {
            break;
        }
        visited += 1;
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten().take(800) {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() { continue; }
            if kind.is_dir() && depth < 3 {
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    pending.push((path, depth + 1));
                }
            } else if kind.is_file() && path.extension().and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(),
                    "wav" | "aif" | "aiff" | "flac" | "mp3" | "ogg" | "m4a"))
            {
                found.push(path);
                if found.len() >= 2400 { break; }
            } else if kind.is_file() && is_midi_path(&path) && midi.len() < 600 {
                midi.push(path);
            }
        }
    }
    found.sort();
    found.dedup();
    midi.sort();
    midi.dedup();
    (found, midi)
}

impl Studio {
    fn refresh_library(&mut self) {
        (self.sample_paths, self.midi_paths) = scan_sample_files(&self.sample_roots);
        self.plugin_paths = scan_plugin_roots(&plugin_scan_roots(&self.settings.plugin_folders));
        self.browser_ready = true;
    }

    /// Record a single-click selection in the Library. This is UI-only: it
    /// never edits the project, pushes undo or recompiles the audio graph.
    /// Insertion happens only when a row is dropped on a valid target.
    fn select_library_row(&mut self, id: String) {
        self.library_selected = Some(id);
        self.status = "Library row selected · drag it onto a target to insert".into();
    }

    fn studio_browser(&mut self, ctx: &egui::Context) {
        if !self.browser_ready { self.refresh_library(); }
        self.ensure_presets_loaded();
        let mut import: Option<PathBuf> = None;
        let mut add_folder = false;
        let mut preview_builtin: Option<(daw_engine::NativeKind, usize)> = None;
        let mut rescan_soundfonts = false;
        let mut refresh = false;
        let mut open_in_sampler: Option<PathBuf> = None;
        let mut slice_sample: Option<PathBuf> = None;
        let mut audition_sample: Option<PathBuf> = None;
        // A single click only selects a Library row. `selected_row` is the
        // row id to highlight; nothing here changes the project.
        let mut selected_row: Option<String> = None;
        let query = self.search.trim().to_lowercase();

        // Settings > ARRANGEMENT picks the edge; the id stays the same so
        // switching sides needs no restart and keeps the explicit width.
        let on_left = self.settings.library_side == LibrarySide::Left;
        let panel = if on_left {
            egui::SidePanel::left("studio_browser")
        } else {
            egui::SidePanel::right("studio_browser")
        };
        panel
            .frame(egui::Frame::default()
                .fill(EG_VOID)
                .stroke(Stroke::new(1.0_f32, EG_LINE))
                .inner_margin(egui::Margin::symmetric(12, 12)))
            // Video-confirmed drift: egui used the content-measured panel width
            // as its NEXT frame's persisted width. Clamp it explicitly so text
            // and nested scrolling content cannot slowly push the DAW right.
            // Width changes only when the user presses the header +/- buttons.
            .exact_width(self.browser_width).resizable(false)
            .show(ctx, |ui| {
                help_region(ui, ui.max_rect(), "LIBRARY");
                ui.horizontal(|ui| {
                    let (label, _) = ui.allocate_exact_size(Vec2::new(64.0, 14.0), Sense::hover());
                    eg_label(ui.painter(), label.left_center(), egui::Align2::LEFT_CENTER, "library", EG_ASH);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("↻").help("RESCAN", "Look again for new samples and plug-ins.").clicked() {
                            refresh = true;
                        }
                        // The arrows point where the inner edge moves: toward
                        // the arrangement grows the Library, toward the
                        // window edge shrinks it. Mirrored on the left.
                        let (narrower, wider) = if on_left { ("‹", "›") } else { ("›", "‹") };
                        if ui.small_button(narrower).help("NARROWER", "Make the Library narrower.").clicked() {
                            self.browser_width = (self.browser_width - 24.0).max(220.0);
                        }
                        if ui.small_button(wider).help("WIDER", "Make the Library wider.").clicked() {
                            self.browser_width = (self.browser_width + 24.0).min(350.0);
                        }
                    });
                });
                ui.add_space(8.0);
                ui.add(egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search this category  ·  Ctrl+F")
                    .id(egui::Id::new("source_search"))
                    .desired_width(f32::INFINITY)).help("SEARCH", "Filter this category. Pick All to search everything.");
                ui.add_space(12.0);

                let counts = [
                    self.factory.library.as_ref().map(|l| l.asset_count()),
                    None,
                    Some(BUILTIN_EFFECTS.len()),
                    Some(MIDI_FX_DEVICES.len()),
                    Some(self.plugin_paths.len()),
                    Some(self.presets.user.len() + daw_core::factory_effect_preset_count()),
                    Some(self.sample_paths.len()),
                    Some(self.sample_roots.len()),
                    None,
                ];
                // Nine category tiles on a 3 x 3 grid.
                let gap = 4.0;
                let tile_w = ((ui.available_width() - 2.0 * gap) / 3.0).floor();
                for row in BROWSER_SECTIONS.chunks(3).zip(counts.chunks(3)) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for ((value, short, help), count) in row.0.iter().zip(row.1) {
                            let selected = self.browser_section == *value;
                            let (rect, response) = ui.allocate_exact_size(Vec2::new(tile_w, 44.0), Sense::click());
                            let painter = ui.painter_at(rect.expand(1.0));
                            if selected {
                                let top = EG_EMBER.gamma_multiply(0.14);
                                let mut mesh = egui::Mesh::default();
                                mesh.colored_vertex(rect.left_top(), top);
                                mesh.colored_vertex(rect.right_top(), top);
                                mesh.colored_vertex(rect.right_bottom(), Color32::TRANSPARENT);
                                mesh.colored_vertex(rect.left_bottom(), Color32::TRANSPARENT);
                                mesh.add_triangle(0, 1, 2);
                                mesh.add_triangle(0, 2, 3);
                                painter.add(egui::Shape::mesh(mesh));
                            } else {
                                painter.rect_filled(rect, 3.0,
                                    if response.hovered() { EG_GRAPHITE } else { EG_CARBON });
                            }
                            painter.rect_stroke(rect, 3.0, Stroke::new(1.0_f32,
                                if selected { EG_EMBER } else { EG_LINE }), egui::StrokeKind::Inside);
                            painter.text(rect.left_top() + Vec2::new(6.0, 5.0), egui::Align2::LEFT_TOP,
                                *short, eg_ui(11.0), EG_BONE);
                            let count_text = count.map_or_else(|| "··".to_string(), |count| format!("{count:02}"));
                            painter.text(rect.left_bottom() + Vec2::new(6.0, -4.0), egui::Align2::LEFT_BOTTOM,
                                count_text, eg_mono(9.5), if selected { EG_EMBER } else { EG_SMOKE });
                            if response.help("CATEGORY", *help).clicked() {
                                self.browser_section = *value;
                            }
                        }
                    });
                }
                ui.add_space(10.0);

                let section = self.browser_section;
                if section == BrowserSection::Factory {
                    self.factory_browser(ui, &query);
                    if self.factory.previewer.track().is_some() {
                        let rect = ui.max_rect();
                        let width = (rect.width() - 8.0).max(120.0);
                        egui::Area::new(egui::Id::new("factory_preview_overlay"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(Pos2::new(rect.left() + 4.0, rect.bottom() - 48.0))
                            .show(ui.ctx(), |ui| {
                                ui.set_width(width);
                                self.factory_preview_player(ui);
                            });
                    }
                    return;
                }
                let show_instruments = matches!(section,
                    BrowserSection::All | BrowserSection::Instruments);
                let show_fx = matches!(section, BrowserSection::All | BrowserSection::Effects);
                let show_midi_fx = matches!(section, BrowserSection::All | BrowserSection::MidiFx);
                let show_plugins = matches!(section, BrowserSection::All | BrowserSection::Plugins);
                let show_presets = matches!(section, BrowserSection::All | BrowserSection::Presets);
                let show_samples = matches!(section, BrowserSection::All | BrowserSection::Samples);
                let show_places = matches!(section, BrowserSection::All | BrowserSection::Places);

                let content_height = ui.available_height();
                egui::ScrollArea::vertical()
                    .id_salt("slate_browser_scroll")
                    .max_height(content_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // The nested scroll content must never advertise a
                        // wider minimum than the sidebar's allocated viewport.
                        ui.set_max_width(ui.available_width());
                        if show_instruments {
                            // Rusty built-in instruments: always available, no files needed.
                            eg_group_row(ui, "built-in instruments", Some(daw_engine::NativeKind::ALL.len()));
                            let selected = self.library_selected.as_deref();
                            self.native_instrument_browser(ui, &query, selected, &mut selected_row, &mut preview_builtin);
                            ui.add_space(10.0);
                            eg_group_row(ui, "instruments", None);
                            // Native devices first: they need no SoundFont.
                            for device in daw_core::NATIVE_DEVICES {
                                // PNO-1, EPN-1, SYN-1 and FM-1 are listed above.
                                // MULTI-SAMPLER instruments are loaded from the Factory section.
                                if daw_engine::NativeKind::from_bank(device.bank).is_some()
                                    || device.bank == MULTISAMPLER_BANK
                                {
                                    continue;
                                }
                                if !format!("{} {}", device.name, device.summary).to_lowercase().contains(&query) {
                                    continue;
                                }
                                let id = format!("native:{}", device.bank);
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let idle = self.recorder.is_none() && self.midi_take.is_none();
                                let row = eg_list_row(ui, EgGlyph::Square, device.name, "NATIVE", is_selected, idle)
                                    .on_hover_text(format!("{} Select it, then drag it onto a MIDI track or empty space to load it.", device.summary))
                                    .on_disabled_hover_text("Finish the active take to change instruments.");
                                row.dnd_set_drag_payload(LibraryItem::Native(device.bank));
                                if row.clicked() {
                                    selected_row = Some(id);
                                }
                            }
                            let selected = self.library_selected.as_deref();
                            self.instrument_rack_browser(
                                ui,
                                &query,
                                selected,
                                &mut selected_row,
                                &mut rescan_soundfonts,
                            );
                            ui.add_space(10.0);
                        }
                        if show_fx {
                            eg_group_row(ui, "effects", None);
                            for kind in BUILTIN_EFFECTS {
                                if !format!("{} {}", kind.label(), effect_description(kind)).to_lowercase().contains(&query) {
                                    continue;
                                }
                                let id = format!("fx:{}", kind.label());
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let idle = self.recorder.is_none() && self.midi_take.is_none();
                                let row = eg_list_row(ui, EgGlyph::Circle, kind.label(), "DRAG", is_selected, idle)
                                    .help(kind.label(), format!("{} Select it, then drag it onto a track, the FX chain or a mixer strip.", effect_description(kind)))
                                    .on_disabled_hover_text("Finish the active take to add effects.");
                                row.dnd_set_drag_payload(LibraryItem::Effect(kind));
                                if row.clicked() {
                                    selected_row = Some(id);
                                }
                            }
                            ui.add_space(10.0);
                        }
                        if show_midi_fx {
                            let matching = MIDI_FX_DEVICES.into_iter()
                                .filter(|kind| kind.label().to_lowercase().contains(&query));
                            eg_group_row(ui, "MIDI FX", Some(matching.clone().count()));
                            for kind in matching {
                                let id = format!("midi-fx:{}", kind.label());
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let idle = self.recorder.is_none() && self.midi_take.is_none();
                                let row = eg_list_row(ui, EgGlyph::Circle, kind.label(), "DRAG", is_selected, idle)
                                    .help(kind.label(), "MIDI processor. Drag it before a MIDI instrument.")
                                    .on_disabled_hover_text("Finish the active take to add MIDI effects.");
                                row.dnd_set_drag_payload(LibraryItem::MidiEffect(kind));
                                if row.clicked() {
                                    selected_row = Some(id);
                                }
                            }
                            ui.add_space(10.0);
                        }
                        if show_plugins {
                            eg_group_row(ui, "installed plugins", Some(self.plugin_paths.len()));
                            let mut matches = self.plugin_paths.iter().filter(|p| p.file_name()
                                .unwrap_or_default().to_string_lossy()
                                .to_lowercase().contains(&query));
                            for path in matches.by_ref().take(200) {
                                let label = path.file_stem().unwrap_or_default().to_string_lossy();
                                let (format, hint, usable) = match path.extension().and_then(|e| e.to_str()) {
                                    Some("clap") => ("CLAP", "Drag onto a track to insert it", true),
                                    Some("vst3") => ("VST3", "Drag onto a track to insert it", true),
                                    Some("lv2") => ("LV2", "Drag onto a track to insert it", true),
                                    Some("so") => ("VST2", "Drag onto a track to render through it", true),
                                    _ => ("LV2", "Bundle discovered. This format cannot be loaded by this host.", false),
                                };
                                let id = format!("plugin:{}", path.display());
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let row = eg_list_row(ui, EgGlyph::Square, &label, format, is_selected, usable)
                                    .help("PLUG-IN", format!("{hint}."))
                                    .on_disabled_hover_text(hint);
                                if usable {
                                    row.dnd_set_drag_payload(LibraryItem::Plugin(path.clone()));
                                }
                                if row.clicked() {
                                    selected_row = Some(id);
                                }
                            }
                            if matches.next().is_some() {
                                ui.small("Showing the first 200 matches. Refine the search for more.");
                            }
                            if self.plugin_paths.is_empty() {
                                ui.label(egui::RichText::new("No CLAP / VST3 / LV2 plugins found")
                                    .size(11.0).color(STUDIO_DIM));
                            }
                            ui.add_space(10.0);
                        }
                        if show_presets {
                            self.presets_browser(ui, &query);
                            ui.add_space(10.0);
                        }
                        if show_samples {
                            eg_group_row(ui, "audio samples", Some(self.sample_paths.len()));
                            for path in self.sample_paths.iter().filter(|p| p.display()
                                .to_string().to_lowercase().contains(&query)).take(500) {
                                let name = path.file_name().unwrap_or_default().to_string_lossy();
                                let tag = path.extension().map(|ext| ext.to_string_lossy().to_uppercase()).unwrap_or_default();
                                let id = format!("sample:{}", path.display());
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let row = eg_list_row(ui, EgGlyph::Wave, &name, &tag, is_selected, true)
                                    .help("SAMPLE", format!("{}. Click to audition it; drag it onto an audio track or a drum pad to place it. Right-click: Open in Sampler.", path.display()));
                                row.dnd_set_drag_payload(LibraryItem::Sample(path.clone()));
                                if row.clicked() {
                                    audition_sample = Some(path.clone());
                                    selected_row = Some(id);
                                }
                                row.context_menu(|ui| {
                                    if ui.button("Open in Sampler")
                                        .on_hover_text("Make a new MIDI track with a SAMPLER playing this file.")
                                        .clicked()
                                    {
                                        open_in_sampler = Some(path.clone());
                                        ui.close();
                                    }
                                    if ui.button("Slice to Drum Rack…")
                                        .on_hover_text("Cut this sample into pads on a new DRUM RACK track, with a MIDI clip that plays it back.")
                                        .clicked()
                                    {
                                        slice_sample = Some(path.clone());
                                        ui.close();
                                    }
                                    if ui.button("Import to an audio track")
                                        .on_hover_text("Place this file on an audio track.")
                                        .clicked()
                                    {
                                        import = Some(path.clone());
                                        ui.close();
                                    }
                                });
                            }
                            if self.sample_paths.is_empty() {
                                ui.label(egui::RichText::new("Add a folder to discover audio")
                                    .size(11.0).color(STUDIO_DIM));
                            }
                            ui.add_space(10.0);
                            if !self.midi_paths.is_empty() {
                                eg_group_row(ui, "midi files", Some(self.midi_paths.len()));
                                for path in self.midi_paths.iter().filter(|p| p.display()
                                    .to_string().to_lowercase().contains(&query)).take(300) {
                                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                                    let id = format!("midi:{}", path.display());
                                    let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                    let row = eg_list_row(ui, EgGlyph::Square, &name, "MIDI", is_selected, true)
                                        .on_hover_text(format!("Select it, then drag {} onto a MIDI track or empty space to import it.", path.display()));
                                    row.dnd_set_drag_payload(LibraryItem::Midi(path.clone()));
                                    if row.clicked() { selected_row = Some(id); }
                                }
                                ui.add_space(10.0);
                            }
                        }
                        if show_places {
                            eg_group_row(ui, "places", None);
                            for path in &self.sample_roots {
                                if query.is_empty() || path.display().to_string()
                                    .to_lowercase().contains(&query) {
                                    ui.label(egui::RichText::new(format!("▱  {}",
                                        path.file_name().unwrap_or_default().to_string_lossy()))
                                        .size(11.0).color(STUDIO_TEXT))
                                        .help("FOLDER", format!("Indexed folder: {}.", path.display()));
                                }
                            }
                            ui.add_space(5.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.small_button("+ Folder").help("ADD FOLDER", "Add a folder of samples to the Library.").clicked() { add_folder = true; }
                                if ui.small_button("Import file…").help("IMPORT FILE",
                                    "File chooser shortcut: import an audio file onto an audio track. Drag Library samples to place them instead.").clicked() {
                                    import = Self::pick_path(false, true);
                                }
                            });
                        }
                    });
            if self.factory.previewer.track().is_some() {
                let rect = ui.max_rect();
                let width = (rect.width() - 8.0).max(120.0);
                egui::Area::new(egui::Id::new("factory_preview_overlay"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(Pos2::new(rect.left() + 4.0, rect.bottom() - 48.0))
                    .show(ui.ctx(), |ui| {
                        ui.set_width(width);
                        self.factory_preview_player(ui);
                    });
            }
            });

        if add_folder
            && let Ok(output) = Command::new("zenity")
                .args(["--file-selection", "--directory", "--title=Choose sample folder"])
                .output()
                && output.status.success()
            {
                let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
                if path.is_dir() && !self.sample_roots.contains(&path) {
                    self.sample_roots.push(path);
                    refresh = true;
                }
        }
        if refresh { self.refresh_library(); self.refresh_presets(); }
        if rescan_soundfonts { self.rescan_soundfonts(); }
        let auditioning = audition_sample.is_some();
        if let Some(path) = audition_sample {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let id = format!("sample:{}", path.display());
            self.factory.previewer.set_volume(self.factory.volume);
            self.factory.previewer.play_track(path, id, name);
        }
        if let Some(id) = selected_row {
            self.select_library_row(id);
            if auditioning {
                if let Some(error) = &self.factory.previewer.error {
                    self.status = format!("Sample selected · preview unavailable: {error}");
                } else {
                    self.status = "Loading sample preview · drag it onto an audio track or pad to place it".into();
                }
            }
        }
        if let Some((kind, preset)) = preview_builtin {
            self.start_native_preview(kind, preset);
        }
        if let Some(path) = open_in_sampler { self.open_in_sampler(path); }
        if let Some(path) = slice_sample {
            self.slice_dialog = Some(SliceDialog::new(SliceTarget::Sample(path)));
        }
        if let Some(path) = import { self.import_audio(path); }
    }
}

#[cfg(test)]
mod browser_geometry_tests {
    use super::*;

    #[test]
    fn discovery_finds_vendor_bundles_and_stops_at_bundle_boundaries() {
        let folder = std::env::temp_dir().join(format!("rustie-test-discovery-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let bundle = folder.join("vendor/Delay.vst3");
        fs::create_dir_all(bundle.join("Contents/Inner.vst3")).unwrap();
        std::os::unix::fs::symlink(&folder, folder.join("vendor/loop")).unwrap();
        let mut paths = Vec::new();
        discover_plugin_bundles(&folder, "vst3", &mut paths);
        fs::remove_dir_all(folder).unwrap();
        assert_eq!(paths, vec![bundle]);
    }

    /// Regression from the 2026-11-18 screencast: the LIBRARY boundary moved
    /// right despite no click/resize. Never let text/layout persist a larger
    /// panel width between frames when the user has not requested resizing.
    #[test]
    fn browser_does_not_grow_over_idle_frames() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        studio.browser_ready = true;
        studio.plugin_paths = vec![PathBuf::from(format!("{}.clap", "LongBundleName".repeat(16)))];
        studio.sample_paths = vec![PathBuf::from(format!("{}.wav", "Loop".repeat(35)))];
        studio.browser_section = BrowserSection::All;
        for (side, width, height) in [
            (LibrarySide::Left, 980.0, 640.0),
            (LibrarySide::Left, 1540.0, 940.0),
            (LibrarySide::Right, 980.0, 640.0),
            (LibrarySide::Right, 1540.0, 940.0),
        ] {
            studio.settings.library_side = side;
            let mut first = None;
            for _ in 0..120 {
                let _ = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height))),
                    ..Default::default()
                }, |ctx| {
                    studio.studio_browser(ctx);
                    // The Library takes the chosen edge; the free area
                    // starts right after its inner boundary.
                    let free = ctx.available_rect();
                    let boundary = if side == LibrarySide::Left { free.left() } else { free.right() };
                    let expected = if side == LibrarySide::Left { studio.browser_width } else { width - studio.browser_width };
                    assert!((expected - boundary).abs() <= 2.0, "{side:?} sidebar edge {boundary}");
                    assert_eq!(*first.get_or_insert(boundary), boundary);
                });
            }
        }
    }

    /// Settings > ARRANGEMENT: LEFT by default, and switching to RIGHT moves
    /// the panel on the very next frame without a restart.
    #[test]
    fn library_renders_on_the_chosen_side_and_switches_live() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.browser_ready = true;
        assert_eq!(studio.settings.library_side, LibrarySide::Left, "LEFT is the default");
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
        let frame = |studio: &mut Studio| {
            let mut panel = None;
            let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                studio.studio_browser(ctx);
                panel = Some(ctx.available_rect());
            });
            panel.unwrap()
        };
        let free = frame(&mut studio);
        assert!((free.left() - studio.browser_width).abs() <= 2.0, "Library on the left: {free:?}");
        assert!((free.right() - screen.right()).abs() <= 1.0);
        studio.set_library_side(LibrarySide::Right);
        let free = frame(&mut studio);
        assert!((free.right() - (screen.right() - studio.browser_width)).abs() <= 2.0, "Library on the right: {free:?}");
        assert!(free.left().abs() <= 1.0);
    }

    #[test]
    fn library_row_selection_is_ui_only() {
        let mut studio = Studio::with_sample_rate(48_000);
        let before = studio.project.clone();
        let undo_before = studio.history.can_undo();
        studio.select_library_row("fx:EQ3".into());
        assert_eq!(studio.library_selected.as_deref(), Some("fx:EQ3"));
        assert_eq!(studio.project, before, "selection never edits the project");
        assert_eq!(studio.history.can_undo(), undo_before, "selection is not an undo step");
    }

    /// Brief 170: the eighth Library tile and its seven devices must be
    /// reachable. The merged candidate rendered only seven tiles, so no MIDI
    /// effect could be dragged onto a track.
    #[test]
    fn library_exposes_the_midi_fx_category_and_all_seven_devices() {
        assert_eq!(BROWSER_SECTIONS.len(), 9, "nine Library category tiles");
        assert!(
            matches!(BROWSER_SECTIONS[3].0, BrowserSection::MidiFx),
            "MIDI effects sit beside the other device categories"
        );
        assert_eq!(BROWSER_SECTIONS[3].1, "MIDI");
        assert!(
            matches!(BROWSER_SECTIONS[5].0, BrowserSection::Presets),
            "device presets have their own Library category"
        );
        assert_eq!(MIDI_FX_DEVICES.len(), 7);

        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.browser_ready = true;
        studio.browser_section = BrowserSection::MidiFx;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                ..Default::default()
            },
            |ctx| studio.studio_browser(ctx),
        );
        let labels: Vec<String> = output.shapes.iter().filter_map(|shape| match &shape.shape {
            // Group headings are letter-spaced with thin spaces.
            egui::epaint::Shape::Text(text) => Some(text.galley.text().replace('\u{2009}', "")),
            _ => None,
        }).collect();
        assert!(labels.iter().any(|text| text == "MIDI FX"), "{labels:?}");
        for kind in MIDI_FX_DEVICES {
            assert!(
                labels.iter().any(|text| text == kind.label()),
                "{} missing from the MIDI FX list: {labels:?}",
                kind.label()
            );
        }
    }
}
