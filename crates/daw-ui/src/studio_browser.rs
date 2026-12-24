// SPDX-License-Identifier: GPL-3.0-or-later
// Original Slate Studio asset browser. No third-party plugin code is loaded here.
// Search vendor subdirectories but treat a bundle as a single entry. Never descend
// into symlinked directories. An explicitly linked bundle can still be selected.
const BROWSER_SECTIONS: [(BrowserSection, &str, &str); 11] = [
    (BrowserSection::Factory, "factory", "show the factory sound library in the list below."),
    (BrowserSection::Instruments, "synths", "show instruments in the list below."),
    (BrowserSection::Effects, "fx", "show effects in the list below."),
    (BrowserSection::Mixing, "mixing", "show mixing tools, bus chains and role-labelled effects: what measures, what processes and where it belongs."),
    (BrowserSection::Mastering, "mastering", "show one-drop master chains, withheld recipes and role-labelled master tools."),
    (BrowserSection::MidiFx, "midi fx", "show midi effects in the list below."),
    (BrowserSection::Plugins, "plug-ins", "show plugins in the list below."),
    (BrowserSection::Presets, "presets", "show factory and user device presets."),
    (BrowserSection::Samples, "samples", "show samples in the list below."),
    (BrowserSection::Places, "places", "show places in the list below."),
    (BrowserSection::All, "all", "show all content in the list below."),
];

/// One glyph per Library category, from the closed `EgGlyph` set.
fn browser_section_glyph(section: BrowserSection) -> EgGlyph {
    match section {
        BrowserSection::Factory => EgGlyph::Crate,
        BrowserSection::Instruments => EgGlyph::Keys,
        BrowserSection::Effects => EgGlyph::Circle,
        BrowserSection::Mixing => EgGlyph::Sliders,
        BrowserSection::Mastering => EgGlyph::Ceiling,
        BrowserSection::MidiFx => EgGlyph::Dots,
        BrowserSection::Plugins => EgGlyph::Plug,
        BrowserSection::Presets => EgGlyph::Stack,
        BrowserSection::Samples => EgGlyph::Wave,
        BrowserSection::Places => EgGlyph::Folder,
        BrowserSection::All => EgGlyph::Grid,
    }
}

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

/// Take up a list row's space without building it when it is scrolled away.
fn skip_hidden_row(ui: &mut egui::Ui) -> bool {
    let row = Vec2::new(ui.available_width(), 28.0);
    let hidden = !ui.is_rect_visible(Rect::from_min_size(ui.next_widget_position(), row));
    if hidden {
        ui.allocate_exact_size(row, Sense::hover());
    }
    hidden
}

impl Studio {
    fn refresh_library(&mut self) {
        self.boot_plugin_catalog = None;
        self.rescan_library();
        self.refresh_trusted_plugin_folders();
        self.install_plugin_scan(scan_plugin_roots(&plugin_scan_roots(&self.settings.plugin_folders)));
        self.browser_ready = true;
    }

    /// Record a single-click selection in the Library. This is UI-only: it
    /// never edits the project, pushes undo or recompiles the audio graph.
    /// Insertion happens only when a row is dropped on a valid target.
    fn select_library_row(&mut self, id: String) {
        self.library_selected = Some(id);
        self.status = "library row selected · drag it onto a target to insert".into();
    }

    /// Keyboard navigation while the Library list owns focus: arrows move
    /// the highlighted row, Enter loads it, Space previews, Escape stops a
    /// preview or releases focus. Consuming the keys here keeps the global
    /// arrangement clip-nudge / seek keys from firing at the same time.
    fn library_keyboard(&mut self, ctx: &egui::Context) {
        if !ctx.memory(|memory| memory.has_focus(library_keyboard_id())) {
            return;
        }
        let down = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
        });
        let up = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
        });
        let enter = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
        });
        let space = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
        let escape = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
        });
        if escape {
            if self.factory.previewer.is_active() {
                self.factory.previewer.stop();
                self.status = "preview stopped".into();
            } else {
                ctx.memory_mut(|memory| memory.surrender_focus(library_keyboard_id()));
                self.status = "library keyboard released".into();
            }
            ctx.request_repaint();
            return;
        }
        if matches!(self.browser_section, BrowserSection::Factory) {
            self.factory_keyboard(ctx, down, up, enter, space);
            return;
        }
        if down || up {
            let rows = self.library.visible.clone();
            if rows.is_empty() {
                return;
            }
            let current = self
                .library_selected
                .as_deref()
                .and_then(|selected| rows.iter().position(|(id, _)| id == selected));
            let index = match (current, down) {
                (Some(index), true) => (index + 1).min(rows.len() - 1),
                (Some(index), false) => index.saturating_sub(1),
                (None, true) => 0,
                (None, false) => rows.len() - 1,
            };
            let (id, item) = rows[index].clone();
            self.library_selected = Some(id);
            self.library.scroll_to_selected = true;
            self.status = if matches!(item, LibraryItem::MasteringRecipe(_) | LibraryItem::Effect(_))
                && let Some(reason) = self.insert_lock_reason()
            {
                reason.to_owned()
            } else {
                format!("{} selected · enter loads · space previews", item.label())
            };
            ctx.request_repaint();
            return;
        }
        if enter {
            if let Some((id, item)) = self
                .library
                .visible
                .iter()
                .find(|(id, _)| Some(id.as_str()) == self.library_selected.as_deref())
                .cloned()
            {
                self.library_selected = Some(id);
                match item {
                    LibraryItem::MasteringRecipe(recipe) if self.recipe_visible_in_library(recipe) => {
                        self.request_recipe(recipe, None);
                    }
                    LibraryItem::Effect(kind) if self.effect_visible_in_library(kind) => {
                        self.insert_effect_from_library_keyboard(kind);
                    }
                    // A filter or category can change before the list redraws.
                    // Never activate a row that was visible only in the prior frame.
                    LibraryItem::MasteringRecipe(_) | LibraryItem::Effect(_) => {}
                    item => self.activate_library_item(item),
                }
                ctx.request_repaint();
            }
            return;
        }
        if space && !self.toggle_library_selected_preview(ctx) {
            if self.playing {
                self.stop_playback();
            } else {
                self.start_playback();
            }
        }
    }

    fn studio_browser(&mut self, ctx: &egui::Context) {
        if !self.browser_ready { self.refresh_library(); }
        self.library.visible.clear();
        self.ensure_presets_loaded();
        if let Some(workers) = &self.library.workers {
            workers.wake.get_or_init(|| ctx.clone());
        }
        self.pump_library_index();
        let mut mark: Option<MarkAction> = None;
        let mut more = false;
        let mut remove_place: Option<PathBuf> = None;
        let mut import: Option<PathBuf> = None;
        let mut add_folder = false;
        let mut preview_builtin: Option<(daw_engine::NativeKind, usize)> = None;
        let mut rescan_soundfonts = false;
        let mut refresh = false;
        let mut open_in_sampler: Option<PathBuf> = None;
        let mut slice_sample: Option<PathBuf> = None;
        let mut audition_sample: Option<PathBuf> = None;
        let mut clicked_item: Option<LibraryItem> = None;
        let mut visible_rows: Vec<(String, LibraryItem)> = Vec::new();
        // A single click only selects a Library row. `selected_row` is the
        // row id to highlight; nothing here changes the project.
        let mut selected_row: Option<String> = None;

        // Settings > ARRANGEMENT picks the edge; the id stays the same so
        // switching sides needs no restart and keeps the explicit width.
        let on_left = self.settings.library_side == LibrarySide::Left;
        let panel = if on_left {
            egui::SidePanel::left("studio_browser")
        } else {
            egui::SidePanel::right("studio_browser")
        };
        let shown = panel
            .frame(egui::Frame::default()
                .fill(EG_VOID)
                .stroke(Stroke::new(1.0_f32, EG_LINE2))
                .inner_margin(egui::Margin::symmetric(12, 12)))
            // Video-confirmed drift: egui used the content-measured panel width
            // as its NEXT frame's persisted width. Clamp it explicitly so text
            // and nested scrolling content cannot slowly push the DAW right.
            // Width changes only when the user presses the header +/- buttons.
            .exact_width(self.browser_width).resizable(false)
            .show(ctx, |ui| {
                help_region(ui, ui.max_rect(), "LIBRARY");
                let library_focused = ctx.memory(|memory| memory.has_focus(library_keyboard_id()));
                let _ = ui.interact(ui.max_rect(), library_keyboard_id(), Sense::focusable_noninteractive());
                if library_focused {
                    ui.painter().rect_stroke(
                        ui.max_rect().shrink(2.0),
                        3.0,
                        Stroke::new(1.0_f32, EG_COBALT),
                        egui::StrokeKind::Inside,
                    );
                }
                ui.horizontal(|ui| {
                    let (label, _) = ui.allocate_exact_size(Vec2::new(64.0, 14.0), Sense::hover());
                    eg_label(ui.painter(), label.left_center(), egui::Align2::LEFT_CENTER, "library", EG_ASH);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let key = Vec2::new(24.0, 20.0);
                        if eg_key(ui, "library-rescan", key, "↻", false, EgKeyStyle::Toggle)
                            .help("RESCAN", "look again for new samples and plug-ins.").clicked() {
                            refresh = true;
                        }
                        // The arrows point where the inner edge moves: toward
                        // the arrangement grows the Library, toward the
                        // window edge shrinks it. Mirrored on the left.
                        let (narrower, wider) = if on_left { ("‹", "›") } else { ("›", "‹") };
                        if eg_key(ui, "library-narrower", key, narrower, false, EgKeyStyle::Toggle)
                            .help("NARROWER", "make the library narrower.").clicked() {
                            self.browser_width = (self.browser_width - 24.0).max(220.0);
                        }
                        if eg_key(ui, "library-wider", key, wider, false, EgKeyStyle::Toggle)
                            .help("WIDER", "make the library wider.").clicked() {
                            self.browser_width = (self.browser_width + 24.0).min(350.0);
                        }
                    });
                });
                ui.add_space(8.0);
                ui.add(egui::TextEdit::singleline(&mut self.search).text_color(EG_BONE)
                    .hint_text(egui::RichText::new("search  ·  ctrl+f").color(EG_ASH))
                    .id(egui::Id::new("source_search"))
                    .desired_width(f32::INFINITY)).help("SEARCH", "filter this category. pick all to search everything.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if eg_key(ui, "library-auto", Vec2::new(44.0, 20.0), "auto", self.library.auto_preview, EgKeyStyle::Toggle)
                        .help("AUTO-PREVIEW", "preview a library row when you click it. off: clicks only select; space previews.")
                        .clicked()
                    {
                        self.library.auto_preview = !self.library.auto_preview;
                        self.library.focus_requested = true;
                    }
                    if eg_key(ui, "library-swap", Vec2::new(44.0, 20.0), "swap", self.library.hot_swap.is_some(), EgKeyStyle::Toggle)
                        .help("HOT-SWAP", "arm in-place replacement for the selected drum pad or midi track instrument. effect cards have their own swap key. clicking a library sound then swaps it with one undo step; click swap again to stop.")
                        .clicked()
                    {
                        self.toggle_hot_swap_target();
                        self.library.focus_requested = true;
                    }
                    if let Some(target) = self.library.hot_swap {
                        let label = match target {
                            HotSwapTarget::Pad { pad, .. } => format!("pad {:02}", pad + 1),
                            HotSwapTarget::Instrument { .. } => "instrument".into(),
                            HotSwapTarget::Effect { .. } => "effect".into(),
                        };
                        ui.label(egui::RichText::new(label).font(eg_mono(9.0)).color(EG_AMBER));
                    }
                });
                ui.add_space(6.0);

                let counts = [
                    self.factory.library.as_ref().map(|l| l.asset_count()),
                    None,
                    Some(BUILTIN_EFFECTS.len()),
                    Some(BUILTIN_EFFECTS.len() + MasteringRecipe::BUS.len()),
                    Some(MasteringRecipe::MASTER.len() + MASTER_TOOLS.len()),
                    Some(MIDI_FX_DEVICES.len()),
                    Some(self.visible_plugin_paths().count()),
                    Some(self.presets.user.len() + daw_core::factory_effect_preset_count()),
                    Some(self.sample_count()),
                    Some(self.library_roots().len()),
                    None,
                ];
                // Category keys on a 3-column grid: glyph, name, real count.
                // The selected key is lit like a hardware key; nothing else is.
                let gap = 4.0;
                let tile_w = ((ui.available_width() - 2.0 * gap) / 3.0).floor();
                for row in BROWSER_SECTIONS.chunks(3).zip(counts.chunks(3)) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for ((value, short, help), count) in row.0.iter().zip(row.1) {
                            let selected = self.browser_section == *value;
                            let (rect, response) = ui.allocate_exact_size(Vec2::new(tile_w, 44.0), Sense::click());
                            response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, *short));
                            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            let painter = ui.painter_at(rect.expand(1.0));
                            let pressed = response.is_pointer_button_down_on();
                            let body = rect.translate(Vec2::new(0.0, if pressed { 1.0 } else { 0.0 }));
                            let hovered = response.hovered() && !selected;
                            let fill = if selected { EG_EMBER_LO } else if hovered { EG_COBALT_LO } else { EG_CARBON };
                            painter.rect_filled(body, EG_KEY_RADIUS, fill);
                            painter.rect_stroke(body, EG_KEY_RADIUS, Stroke::new(1.0_f32,
                                if selected { EG_EMBER } else if hovered { EG_COBALT } else { EG_LINE2 }), egui::StrokeKind::Inside);
                            let ink = if selected { EG_EMBER } else if hovered { EG_COBALT } else { EG_ASH };
                            // Top row: glyph and real count. Bottom: the name.
                            let icon = Rect::from_min_size(body.left_top() + Vec2::new(7.0, 7.0), Vec2::splat(10.0));
                            eg_glyph_icon(&painter, icon, browser_section_glyph(*value), ink);
                            if let Some(count) = count {
                                painter.text(body.right_top() + Vec2::new(-6.0, 6.0), egui::Align2::RIGHT_TOP,
                                    eg_compact_count(*count), eg_mono(9.0), if selected { EG_EMBER } else { EG_SMOKE });
                            }
                            painter.text(body.left_bottom() + Vec2::new(7.0, -5.0), egui::Align2::LEFT_BOTTOM,
                                *short, eg_ui(11.0), if selected { EG_BONE } else { EG_ASH });
                            if response.help("CATEGORY", *help).clicked() {
                                self.browser_section = *value;
                            }
                        }
                    });
                }
                ui.add_space(10.0);

                let query = self.search.trim().to_lowercase();
                let section = self.browser_section;
                if !matches!(section, BrowserSection::Factory | BrowserSection::Places) {
                    let samples = matches!(section, BrowserSection::All | BrowserSection::Samples);
                    self.library_filter_controls(ui, samples);
                    ui.add_space(6.0);
                }
                if section == BrowserSection::Factory {
                    self.factory_browser(ui, &query);
                    if self.factory.previewer.track().is_some() {
                        let rect = ui.max_rect();
                        let width = (rect.width() - 8.0).max(120.0);
                        egui::Area::new(egui::Id::new("factory_preview_overlay"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(Pos2::new(rect.left() + 4.0, rect.bottom() - 82.0))
                            .show(ui.ctx(), |ui| {
                                ui.set_width(width);
                                self.factory_preview_player(ui);
                            });
                    }
                    return;
                }
                let marks_only = self.library.filter.marks_only();
                let show_instruments = matches!(section,
                    BrowserSection::All | BrowserSection::Instruments);
                let show_mixing = matches!(section, BrowserSection::Mixing);
                let show_mastering = matches!(section, BrowserSection::Mastering);
                let show_fx = matches!(section, BrowserSection::All | BrowserSection::Effects);
                let show_midi_fx = matches!(section, BrowserSection::All | BrowserSection::MidiFx);
                let show_plugins = matches!(section, BrowserSection::All | BrowserSection::Plugins);
                let show_presets = matches!(section, BrowserSection::All | BrowserSection::Presets);
                let show_samples = matches!(section, BrowserSection::All | BrowserSection::Samples);
                let show_places = matches!(section, BrowserSection::All | BrowserSection::Places);

                if show_mastering || show_mixing {
                    self.mastering_library_header(ui);
                }
                let content_height = ui.available_height();
                egui::ScrollArea::vertical()
                    .id_salt(("slate_browser_scroll", show_mastering, show_mastering && self.mastering.tools_tab))
                    .max_height(content_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // The nested scroll content must never advertise a
                        // wider minimum than the sidebar's allocated viewport.
                        ui.set_max_width(ui.available_width());
                        // Rows sit edge to edge: their own height is the rhythm.
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if show_instruments {
                            // Rusty built-in instruments: always available, no files needed.
                            eg_group_row(ui, "built-in instruments", (!marks_only).then_some(daw_engine::NativeKind::ALL.len()));
                            let selected = self.library_selected.as_deref();
                            self.native_instrument_browser(ui, &query, selected, &mut selected_row, &mut preview_builtin, &mut mark, &mut visible_rows);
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
                                let id = format!("native:{}", device.bank);
                                if !self.library_matches(&id, &format!("{} {}", device.name, device.summary), &query) {
                                    continue;
                                }
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let idle = self.recorder.is_none() && self.midi_take.is_none();
                                let row = eg_list_row(ui, EgGlyph::Keys, &marked_name(&self.library.marks, &id, device.name), "DRAG", is_selected, idle)
                                    .on_hover_text(format!("{} select it, then drag it onto a midi track or empty space to load it.", device.summary))
                                    .on_disabled_hover_text("finish the active take to change instruments.");
                                paint_row_marks(ui, &row, &self.library.marks, &id);
                                row.context_menu(|ui| { eg_menu_body(ui); mark_menu(ui, &self.library.marks, &id, true, &mut mark); });
                                row.dnd_set_drag_payload(LibraryItem::Native(device.bank));
                                if is_selected && self.library.scroll_to_selected {
                                    row.scroll_to_me(Some(egui::Align::Center));
                                }
                                visible_rows.push((id.clone(), LibraryItem::Native(device.bank)));
                                if row.clicked() {
                                    selected_row = Some(id.clone());
                                    clicked_item = Some(LibraryItem::Native(device.bank));
                                }
                            }
                            let selected = self.library_selected.as_deref();
                            self.instrument_rack_browser(
                                ui,
                                &query,
                                selected,
                                &mut selected_row,
                                &mut rescan_soundfonts,
                                &mut mark,
                                &mut visible_rows,
                            );
                            ui.add_space(10.0);
                        }
                        if section == BrowserSection::All {
                            self.all_recipe_browser(ui, &query, &mut visible_rows);
                        }
                        if show_mixing {
                            self.mixing_browser(ui, &query, &mut visible_rows);
                            ui.add_space(10.0);
                        }
                        if show_mastering {
                            self.mastering_browser(ui, &query, &mut visible_rows);
                            ui.add_space(10.0);
                        }
                        if show_fx {
                            eg_group_row(ui, "effects", None);
                            for kind in BUILTIN_EFFECTS {
                                let id = format!("fx:{}", kind.label());
                                if !self.library_matches(&id, &format!("{} {}", kind.label(), effect_description(kind)), &query) {
                                    continue;
                                }
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let lock = self.insert_lock_reason();
                                let tag = if lock.is_some() { "LOCKED" } else { "DRAG" };
                                let glyph = if lock.is_some() { EgGlyph::Lock } else { EgGlyph::Circle };
                                let row = eg_list_row(ui, glyph, &marked_name(&self.library.marks, &id, kind.label()), tag, is_selected, lock.is_none());
                                let row = if let Some(reason) = lock {
                                    row.help("INSERTS LOCKED", reason).on_hover_text(reason)
                                } else {
                                    row.dnd_set_drag_payload(LibraryItem::Effect(kind));
                                    row.help(kind.label(), format!("{} select it, then drag it onto a track, the fx chain or a mixer strip.", effect_description(kind)))
                                };
                                paint_row_marks(ui, &row, &self.library.marks, &id);
                                row.context_menu(|ui| { eg_menu_body(ui); mark_menu(ui, &self.library.marks, &id, true, &mut mark); });
                                if is_selected && self.library.scroll_to_selected {
                                    row.scroll_to_me(Some(egui::Align::Center));
                                }
                                visible_rows.push((id.clone(), LibraryItem::Effect(kind)));
                                if row.clicked() {
                                    selected_row = Some(id.clone());
                                    clicked_item = Some(LibraryItem::Effect(kind));
                                }
                            }
                            ui.add_space(10.0);
                        }
                        if show_midi_fx {
                            let matching: Vec<_> = MIDI_FX_DEVICES.into_iter()
                                .filter(|kind| self.library_matches(&format!("midi-fx:{}", kind.label()), kind.label(), &query))
                                .collect();
                            eg_group_row(ui, "midi fx", Some(matching.len()));
                            for kind in matching {
                                let id = format!("midi-fx:{}", kind.label());
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let idle = self.recorder.is_none() && self.midi_take.is_none();
                                let row = eg_list_row(ui, EgGlyph::Dots, &marked_name(&self.library.marks, &id, kind.label()), "DRAG", is_selected, idle)
                                    .help(kind.label(), "midi processor. drag it before a midi instrument.")
                                    .on_disabled_hover_text("finish the active take to add midi effects.");
                                paint_row_marks(ui, &row, &self.library.marks, &id);
                                row.context_menu(|ui| { eg_menu_body(ui); mark_menu(ui, &self.library.marks, &id, true, &mut mark); });
                                row.dnd_set_drag_payload(LibraryItem::MidiEffect(kind));
                                if is_selected && self.library.scroll_to_selected {
                                    row.scroll_to_me(Some(egui::Align::Center));
                                }
                                visible_rows.push((id.clone(), LibraryItem::MidiEffect(kind)));
                                if row.clicked() {
                                    selected_row = Some(id.clone());
                                    clicked_item = Some(LibraryItem::MidiEffect(kind));
                                }
                            }
                            ui.add_space(10.0);
                        }
                        if show_plugins {
                            eg_group_row(ui, "plug-ins", Some(self.visible_plugin_paths().count()));
                            let mut matches = self.visible_plugin_paths().filter(|p| self.library_matches(
                                &format!("plugin:{}", p.display()),
                                &p.file_name().unwrap_or_default().to_string_lossy(), &query));
                            for path in matches.by_ref().take(200) {
                                let label = path.file_stem().unwrap_or_default().to_string_lossy();
                                let (format, hint, usable) = match plugin_format(path) {
                                    Some("VST2") => ("VST2", "drag onto a track to render through it", true),
                                    Some(format) => (format, "drag onto a track to insert it", true),
                                    None => ("", "this plug-in format cannot be loaded", false),
                                };
                                let id = format!("plugin:{}", path.display());
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let row = eg_list_row(ui, EgGlyph::Plug, &marked_name(&self.library.marks, &id, &label), format, is_selected, usable)
                                    .help("PLUG-IN", format!("{hint}."))
                                    .on_disabled_hover_text(hint);
                                paint_row_marks(ui, &row, &self.library.marks, &id);
                                row.context_menu(|ui| { eg_menu_body(ui); mark_menu(ui, &self.library.marks, &id, true, &mut mark); });
                                if usable {
                                    row.dnd_set_drag_payload(LibraryItem::Plugin(path.clone()));
                                }
                                if is_selected && self.library.scroll_to_selected {
                                    row.scroll_to_me(Some(egui::Align::Center));
                                }
                                if usable {
                                    visible_rows.push((id.clone(), LibraryItem::Plugin(path.clone())));
                                }
                                if row.clicked() {
                                    selected_row = Some(id.clone());
                                    if usable {
                                        clicked_item = Some(LibraryItem::Plugin(path.clone()));
                                    }
                                }
                            }
                            if matches.next().is_some() {
                                ui.label(egui::RichText::new("first 200 shown. type to narrow it down.")
                                    .font(eg_ui(11.0)).color(EG_ASH));
                            }
                            if self.visible_plugin_paths().next().is_none() {
                                if self.plugin_paths.is_empty() {
                                    eg_empty_state(ui, EgGlyph::Plug, "no clap, vst3 or lv2 plug-ins found. install some, then rescan.", None);
                                } else {
                                    eg_empty_state(ui, EgGlyph::Plug, "every found plug-in is hidden. show them in plug-ins > manager.", None);
                                }
                            }
                            ui.add_space(10.0);
                        }
                        if show_presets {
                            self.presets_browser(ui, &query);
                            ui.add_space(10.0);
                        }
                        if show_samples {
                            let total = if self.library.workers.is_some() { self.library.sample_total } else { self.sample_paths.len() };
                            eg_group_row(ui, "samples", Some(total));
                            for path in &self.sample_paths {
                                // Rows out of view cost their height and nothing else.
                                if skip_hidden_row(ui) {
                                    continue;
                                }
                                ui.push_id(path, |ui| {
                                let name = path.file_name().unwrap_or_default().to_string_lossy();
                                let tag = path.extension().map(|ext| ext.to_string_lossy().to_uppercase()).unwrap_or_default();
                                let id = format!("sample:{}", path.display());
                                let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                let playing = self.factory.previewer.track().is_some_and(|track| track.id == id);
                                let row = eg_row(ui, EgRow {
                                    glyph: EgGlyph::Wave,
                                    name: &marked_name(&self.library.marks, &id, &name),
                                    tag: &tag,
                                    selected: is_selected,
                                    enabled: true,
                                    nested: false,
                                    progress: playing.then(|| self.factory.previewer.progress_fraction()).flatten(),
                                })
                                    .help("SAMPLE", format!("{}. click to audition it; drag it onto an audio track or a drum pad to place it. space previews it again. right-click: favourite, tag or open in sampler.", path.display()));
                                paint_row_marks(ui, &row, &self.library.marks, &id);
                                row.dnd_set_drag_payload(LibraryItem::Sample(path.clone()));
                                if is_selected && self.library.scroll_to_selected {
                                    row.scroll_to_me(Some(egui::Align::Center));
                                }
                                visible_rows.push((id.clone(), LibraryItem::Sample(path.clone())));
                                if row.clicked() {
                                    if self.library.auto_preview {
                                        audition_sample = Some(path.clone());
                                    }
                                    selected_row = Some(id.clone());
                                    clicked_item = Some(LibraryItem::Sample(path.clone()));
                                }
                                row.context_menu(|ui| { eg_menu_body(ui);
                                    mark_menu(ui, &self.library.marks, &id, true, &mut mark);
                                    ui.separator();
                                    if ui.button("open in sampler")
                                        .on_hover_text("make a new midi track with a SAMPLER playing this file.")
                                        .clicked()
                                    {
                                        open_in_sampler = Some(path.clone());
                                        ui.close();
                                    }
                                    if ui.button("slice to drum rack…")
                                        .on_hover_text("cut this sample into pads on a new DRUM RACK track, with a midi clip that plays it back.")
                                        .clicked()
                                    {
                                        slice_sample = Some(path.clone());
                                        ui.close();
                                    }
                                    if ui.button("import to an audio track")
                                        .on_hover_text("place this file on an audio track.")
                                        .clicked()
                                    {
                                        import = Some(path.clone());
                                        ui.close();
                                    }
                                });
                                });
                            }
                            if self.library.index.truncated {
                                ui.label(egui::RichText::new(format!("only the first {} files are indexed. remove a folder to see the rest.", index::MAX_ENTRIES))
                                    .font(eg_ui(11.0)).color(EG_ASH));
                            }
                            if total > self.sample_paths.len() {
                                ui.label(egui::RichText::new(format!("{} of {total} shown", self.sample_paths.len()))
                                    .font(eg_ui(11.0)).color(EG_ASH));
                                more |= eg_key(ui, "library-more", Vec2::new(72.0, 24.0), "more", false, EgKeyStyle::Toggle)
                                    .help("MORE", "show more matches.").clicked();
                            }
                            if self.sample_count() > 0 && total == 0 {
                                eg_empty_state(ui, EgGlyph::Wave, "no samples match.", None);
                            }
                            if self.library_indexing() {
                                eg_empty_state(ui, EgGlyph::Wave, "indexing your folders…", None);
                            } else if self.sample_count() == 0
                                && eg_empty_state(ui, EgGlyph::Wave, "no samples yet. add a folder of audio.", Some("+ folder"))
                                    .is_some_and(|key| key.clicked())
                            {
                                add_folder = true;
                            }
                            ui.add_space(10.0);
                            if !self.midi_paths.is_empty() {
                                let total = if self.library.workers.is_some() { self.library.midi_total } else { self.midi_paths.len() };
                                eg_group_row(ui, "midi files", Some(total));
                                for path in &self.midi_paths {
                                    if skip_hidden_row(ui) {
                                        continue;
                                    }
                                    ui.push_id(path, |ui| {
                                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                                    let id = format!("midi:{}", path.display());
                                    let is_selected = self.library_selected.as_deref() == Some(id.as_str());
                                    let row = eg_list_row(ui, EgGlyph::Note, &marked_name(&self.library.marks, &id, &name), "MID", is_selected, true)
                                        .on_hover_text(format!("select it, then drag {} onto a midi track or empty space to import it.", path.display()));
                                    paint_row_marks(ui, &row, &self.library.marks, &id);
                                    row.context_menu(|ui| { eg_menu_body(ui); mark_menu(ui, &self.library.marks, &id, true, &mut mark); });
                                    row.dnd_set_drag_payload(LibraryItem::Midi(path.clone()));
                                    if is_selected && self.library.scroll_to_selected {
                                        row.scroll_to_me(Some(egui::Align::Center));
                                    }
                                    visible_rows.push((id.clone(), LibraryItem::Midi(path.clone())));
                                    if row.clicked() {
                                        selected_row = Some(id.clone());
                                        clicked_item = Some(LibraryItem::Midi(path.clone()));
                                    }
                                    });
                                }
                                if total > self.midi_paths.len() {
                                    more |= eg_key(ui, "library-more-midi", Vec2::new(72.0, 24.0), "more", false, EgKeyStyle::Toggle)
                                        .help("MORE", "show more matches.").clicked();
                                }
                                ui.add_space(10.0);
                            }
                        }
                        if show_places {
                            eg_group_row(ui, "places", None);
                            for path in &self.library_roots() {
                                if query.is_empty() || path.display().to_string()
                                    .to_lowercase().contains(&query) {
                                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                                    let added = self.settings.library_places.contains(path);
                                    let unreadable = self.library.index.unreadable.contains(path);
                                    let row = eg_row(ui, EgRow {
                                        glyph: EgGlyph::Folder,
                                        name: &name,
                                        tag: if unreadable { "no access" } else { "" },
                                        selected: false,
                                        enabled: true,
                                        nested: false,
                                        progress: None,
                                    })
                                    .help("FOLDER", format!("indexed folder: {}.", path.display()));
                                    if added {
                                        row.context_menu(|ui| { eg_menu_body(ui);
                                            if ui.button("remove from library").clicked() {
                                                remove_place = Some(path.clone());
                                                ui.close();
                                            }
                                        });
                                    }
                                }
                            }
                            ui.add_space(5.0);
                            ui.horizontal_wrapped(|ui| {
                                if eg_key(ui, "add_folder", Vec2::new(72.0, 24.0), "+ folder", false, EgKeyStyle::Toggle)
                                    .help("ADD FOLDER", "add a folder of samples to the library.").clicked() { add_folder = true; }
                                if eg_key(ui, "import_file", Vec2::new(72.0, 24.0), "import…", false, EgKeyStyle::Toggle).help("IMPORT FILE",
                                    "file chooser shortcut: import an audio file onto an audio track. drag library samples to place them instead.").clicked() {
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
                    .fixed_pos(Pos2::new(rect.left() + 4.0, rect.bottom() - 82.0))
                    .show(ui.ctx(), |ui| {
                        ui.set_width(width);
                        self.factory_preview_player(ui);
                    });
            }
            });
        self.library.visible = visible_rows;
        self.library.panel = shown.response.rect;
        self.library.scroll_to_selected = false;
        self.library_tag_editor(ctx);
        if let Some(action) = mark {
            self.apply_mark(action);
        }
        if more {
            self.library.limit += LIBRARY_PAGE;
        }
        if let Some(folder) = remove_place {
            self.remove_library_place(&folder);
        }

        if add_folder
            && let Ok(output) = Command::new("zenity")
                .args(["--file-selection", "--directory", "--title=Choose sample folder"])
                .output()
                && output.status.success()
            {
                let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
                if path.is_dir() {
                    self.add_library_place(path);
                }
        }
        self.finish_library_close(ctx);
        if refresh { self.refresh_library(); self.refresh_presets(); }
        if rescan_soundfonts { self.rescan_soundfonts(); }
        if let Some(id) = selected_row {
            self.select_library_row(id);
            self.library.focus_requested = true;
        }
        // A click with hot-swap armed replaces the target in place and
        // consumes the click instead of merely auditioning it.
        let mut consumed_click = false;
        if let Some(item) = clicked_item
            && self.library.hot_swap.is_some()
            && self.apply_hot_swap_item(&item)
        {
            consumed_click = true;
        }
        if let Some((kind, preset)) = preview_builtin {
            let mut builtin_swapped = false;
            if self.library.hot_swap.is_some()
                && self.apply_hot_swap_item(&LibraryItem::Device(kind, preset))
            {
                builtin_swapped = true;
                consumed_click = true;
            }
            if !builtin_swapped && self.library.auto_preview {
                self.start_native_preview(kind, preset);
            }
        }
        if !consumed_click
            && let Some(path) = audition_sample
        {
            self.audition_library_sample(path);
            if let Some(error) = &self.factory.previewer.error {
                self.status = format!("sample selected · preview unavailable: {error}");
            } else {
                self.status = "loading sample preview · drag it onto an audio track or pad to place it".into();
            }
        }
        if let Some(path) = open_in_sampler { self.open_in_sampler(path); }
        if let Some(path) = slice_sample {
            self.slice_dialog = Some(SliceDialog::new(SliceTarget::Sample(path)));
        }
        if let Some(path) = import { self.import_audio(path); }
        if std::mem::take(&mut self.library.focus_requested) {
            ctx.memory_mut(|memory| memory.request_focus(library_keyboard_id()));
        }
        // Use the rows and filters drawn in this frame, before Session handles
        // keys, so a same-frame search or category change cannot activate a
        // stale selection.
        self.library_keyboard(ctx);
        self.library_mastering_keyboard(ctx);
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

    #[test]
    fn ctrl_f_focuses_the_library_search_field() {
        use egui::{Event, RawInput};
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.browser_ready = true;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 720.0));
        let modifiers = egui::Modifiers { command: true, ctrl: true, ..Default::default() };
        let _ = ctx.run(RawInput {
            screen_rect: Some(screen),
            modifiers,
            events: vec![Event::Key {
                key: egui::Key::F,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        }, |ctx| {
            studio.editor_shortcuts(ctx);
            studio.studio_browser(ctx);
        });
        assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new("source_search"))));
        let _ = ctx.run(RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            studio.studio_browser(ctx);
            assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new("source_search"))),
                "the browser draws and keeps the focused search field");
        });
    }

    #[test]
    fn browser_focus_enables_arrow_navigation_in_the_library() {
        use egui::{Event, RawInput};
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.browser_ready = true;
        studio.browser_section = BrowserSection::Samples;
        studio.library.auto_preview = false;
        studio.sample_paths = vec![PathBuf::from("/tmp/kick.wav")];
        studio.library.focus_requested = true;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 720.0));
        let _ = ctx.run(RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            studio.studio_browser(ctx);
        });
        assert!(ctx.memory(|memory| memory.has_focus(library_keyboard_id())));
        assert_eq!(studio.library.visible.len(), 1, "the sample row is navigable: {:?}", studio.library.visible);
        let _ = ctx.run(RawInput {
            screen_rect: Some(screen),
            events: vec![Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }, |ctx| {
            studio.studio_browser(ctx);
            assert!(!ctx.input(|input| input.key_pressed(egui::Key::ArrowDown)),
                "the focused Library consumes the arrow");
        });
        assert_eq!(studio.library_selected.as_deref(), Some("sample:/tmp/kick.wav"));
        // The widget is drawn each frame, so focus survives the next frame.
        let _ = ctx.run(RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            studio.studio_browser(ctx);
        });
        assert!(ctx.memory(|memory| memory.has_focus(library_keyboard_id())));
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
    fn every_library_category_has_its_own_glyph_and_a_lowercase_name() {
        let glyphs: Vec<EgGlyph> = BROWSER_SECTIONS.iter().map(|(section, _, _)| browser_section_glyph(*section)).collect();
        for (index, glyph) in glyphs.iter().enumerate() {
            assert!(!glyphs[index + 1..].contains(glyph), "duplicate glyph {glyph:?}");
        }
        for (_, name, _) in BROWSER_SECTIONS {
            assert_eq!(name, name.to_lowercase(), "category names are lowercase");
            assert!(name.chars().count() <= 10, "{name} is longer than one short label");
        }
    }

    #[test]
    fn library_exposes_the_midi_fx_category_and_all_seven_devices() {
        assert_eq!(BROWSER_SECTIONS.len(), 11, "eleven Library category tiles");
        let index = |section: BrowserSection| BROWSER_SECTIONS.iter()
            .position(|(candidate, _, _)| *candidate == section).expect("category tile");
        assert!(index(BrowserSection::Mixing) < index(BrowserSection::Mastering));
        assert!(index(BrowserSection::Mastering) < index(BrowserSection::MidiFx));
        assert_eq!(BROWSER_SECTIONS[index(BrowserSection::MidiFx)].1, "midi fx");
        assert_eq!(BROWSER_SECTIONS[index(BrowserSection::Mixing)].1, "mixing");
        assert_eq!(BROWSER_SECTIONS[index(BrowserSection::Mastering)].1, "mastering");
        assert_eq!(BROWSER_SECTIONS[index(BrowserSection::Presets)].1, "presets");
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

    #[test]
    fn space_on_a_focused_built_in_preset_previews_while_playback_keeps_running() {
        use egui::{Event, RawInput};
        let ctx = eg_test_context();
        let dir = std::env::temp_dir().join(format!(
            "rusty-460-native-space-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("previews")).unwrap();
        let preview_path = dir.join("previews/native-synth.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&preview_path, spec).unwrap();
        for _ in 0..4_800 {
            writer.write_sample(0.25_f32).unwrap();
            writer.write_sample(0.25_f32).unwrap();
        }
        writer.finalize().unwrap();
        let kind = daw_engine::NativeKind::Poly;
        let preset = 0;
        let name = kind.presets()[preset].name;
        let id = native_preset_id(kind.bank(), name);
        let row_id = format!("native-preset:{}:{}", kind.bank(), name);

        let mut studio = Studio::with_sample_rate(48_000);
        studio.browser_ready = true;
        studio.playing = true;
        studio.browser_section = BrowserSection::Instruments;
        studio.library_selected = Some(row_id.clone());
        studio.factory.library = Some(Arc::new(ContentLibrary {
            root: dir.clone(),
            packs: vec![],
            errors: vec![],
        }));
        studio.factory.previews = Some(Arc::new(PreviewManifest {
            items: vec![PreviewItem {
                id: id.clone(),
                name: name.to_string(),
                path: "previews/native-synth.wav".into(),
                silent: false,
                ..Default::default()
            }],
            ..Default::default()
        }));
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 720.0));
        let _ = ctx.run(RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            studio.studio_browser(ctx);
        });
        studio.library.visible = vec![(row_id.clone(), LibraryItem::Device(kind, preset))];
        studio.library.focus_requested = true;
        let _ = ctx.run(RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            studio.studio_browser(ctx);
        });
        assert!(ctx.memory(|memory| memory.has_focus(library_keyboard_id())));
        let _ = ctx.run(RawInput {
            screen_rect: Some(screen),
            events: vec![Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }, |ctx| {
            studio.studio_browser(ctx);
        });
        assert!(studio.playing, "space on a focused built-in preset must not stop playback: {}", studio.status);
        assert_eq!(
            studio.factory.previewer.track().map(|track| track.id.clone()),
            Some(id),
            "the focused preset must be routed to the audition player: {}",
            studio.status
        );
        drop(studio);
        let _ = fs::remove_dir_all(dir);
    }
}
